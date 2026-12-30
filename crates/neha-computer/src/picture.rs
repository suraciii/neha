//! The picture a Bot sees and the coordinates it touches.
//!
//! The picture type and its coordinate mapping live in [`neha::computer`]; this
//! module owns the bounded JPEG encoding and decoding around them, which needs
//! the `image` crate. One place turns pixels into the JPEG
//! ([`encode_picture`]), and the decode helpers below validate the bytes a wire
//! or record carries, so a picture's scale and its clicks can never disagree.

use base64::Engine as _;
use image::ImageDecoder as _;

pub use neha::computer::{Picture, map_to_display};

/// The media type every picture has.
pub const MEDIA_TYPE: &str = "image/jpeg";

/// Encodes one bounded picture as the channel's URL-safe base64 wire value.
#[must_use]
pub fn wire_picture(picture: &Picture) -> neha::computer::WirePicture {
    neha::computer::WirePicture {
        media_type: picture.media_type.to_owned(),
        bytes: base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&picture.bytes),
        width: picture.width,
        height: picture.height,
        display_width: picture.display_width,
        display_height: picture.display_height,
    }
}

/// The longest edge a picture keeps, in pixels.
pub const MAX_EDGE: u32 = 1280;

/// The largest picture this Computer sends back, in bytes.
pub const MAX_PICTURE_BYTES: usize = 256 * 1024;

/// The longest edge a User's window preview keeps, in pixels.
pub const PREVIEW_MAX_EDGE: u32 = 640;

/// The largest JPEG a User's window preview carries, in bytes.
pub const PREVIEW_MAX_PICTURE_BYTES: usize = 48 * 1024;

/// The JPEG quality a picture is encoded at before its size is checked.
const QUALITY: u8 = 80;

/// The largest allocation one bounded decode of a picture may ask for.
///
/// A picture is at most [`MAX_EDGE`] on each side, so four bytes per pixel
/// covers the RGB frame a decoder builds and the decoder's own buffers.
const MAX_DECODE_ALLOC: u64 = 4 * MAX_EDGE as u64 * MAX_EDGE as u64;

/// Why a picture could not be made.
#[derive(Debug, thiserror::Error)]
pub enum PictureError {
    /// The pixels did not match the size they were given.
    #[error("the screen's pixels are {0} bytes, not {1}")]
    Pixels(usize, usize),
    /// The encoder refused the frame.
    #[error("the screen could not be encoded: {0}")]
    Encoding(String),
    /// The picture is still larger than this Computer sends.
    #[error("the screen's picture is {size} bytes, larger than {limit}")]
    TooLarge {
        /// The encoded size.
        size: usize,
        /// The limit.
        limit: usize,
    },
}

/// Returns the picture one Computer described on the wire, when its media
/// type is one this build makes and its bytes are a JPEG this build reads.
///
/// A sender copies the fields from a picture it made; a media type this
/// build does not make, a declared size outside the picture bounds, or
/// bytes that do not decode as a bounded JPEG are not pictures the loop can
/// read, so they yield `None`. Validating the whole JPEG is CPU-bound; async
/// callers run this on `spawn_blocking`.
#[must_use]
pub fn from_encoded(
    media_type: &str,
    bytes: Vec<u8>,
    width: u32,
    height: u32,
    display_width: u32,
    display_height: u32,
) -> Option<Picture> {
    if media_type != MEDIA_TYPE
        || width == 0
        || height == 0
        || width > MAX_EDGE
        || height > MAX_EDGE
        || decoded_jpeg_size(&bytes).is_none()
    {
        return None;
    }

    Some(Picture {
        media_type: MEDIA_TYPE,
        bytes: bytes.into(),
        width,
        height,
        display_width,
        display_height,
    })
}

/// Returns the picture a record's JPEG bytes hold, when they decode.
///
/// A record names a picture by its digest and keeps no declared size, so
/// the decoded size is the picture's size. The decode is bounded like the
/// wire's: bytes a Computer could not have sent are not a picture. Validating
/// the whole JPEG is CPU-bound; async callers run this on `spawn_blocking`.
#[must_use]
pub fn from_jpeg(bytes: Vec<u8>) -> Option<Picture> {
    let (width, height) = decoded_jpeg_size(&bytes)?;

    Some(Picture {
        media_type: MEDIA_TYPE,
        bytes: bytes.into(),
        width,
        height,
        display_width: width,
        display_height: height,
    })
}

/// Whether every pixel in the picture is black.
///
/// A desktop that has not painted its first browser frame yet can answer
/// with an all-black picture; a caller uses this to wait for pixels that
/// carry the screen.
#[must_use]
pub fn is_black(picture: &Picture) -> bool {
    let Ok(decoded) = image::load_from_memory_with_format(&picture.bytes, image::ImageFormat::Jpeg)
    else {
        return true;
    };
    is_rgb_black(decoded.to_rgb8().as_raw())
}

/// Whether every pixel is the same color.
///
/// A browser can map its window before it paints anything; the first frame
/// is then a blank white (or black) rectangle. A caller waits for a frame
/// with content rather than handing that placeholder to a Model.
#[must_use]
pub fn is_blank(picture: &Picture) -> bool {
    let Ok(decoded) = image::load_from_memory_with_format(&picture.bytes, image::ImageFormat::Jpeg)
    else {
        return true;
    };
    is_rgb_blank(decoded.to_rgb8().as_raw())
}

/// Whether every pixel of a tightly packed RGB frame is black.
///
/// This is the pre-encoding half of [`is_black`]: a capture can refuse a
/// locked or unpainted screen before spending time on a JPEG encode. A frame
/// with no pixels, or one whose length is not a whole number of pixels, fails
/// closed as black. The scan stops at the first pixel that is not black.
#[must_use]
pub fn is_rgb_black(rgb: &[u8]) -> bool {
    if !rgb.len().is_multiple_of(3) {
        return true;
    }
    rgb.as_chunks::<3>()
        .0
        .iter()
        .all(|pixel| pixel == &[0, 0, 0])
}

/// Whether every pixel of a tightly packed RGB frame is the same color.
///
/// This is the pre-encoding half of [`is_blank`]: a caller waiting for the
/// first painted frame checks the raw pixels instead of encoding a JPEG and
/// decoding it again. A frame with no pixels, or one whose length is not a
/// whole number of pixels, fails closed as blank. The scan stops at the first
/// pixel that differs from the first.
#[must_use]
pub fn is_rgb_blank(rgb: &[u8]) -> bool {
    if !rgb.len().is_multiple_of(3) {
        return true;
    }
    let (pixels, _) = rgb.as_chunks::<3>();
    let Some((first, rest)) = pixels.split_first() else {
        return true;
    };
    rest.iter().all(|pixel| pixel == first)
}

/// Returns the size of the bounded JPEG these bytes hold, when they decode.
///
/// The bytes are refused before the decode when they are larger than any
/// picture a Computer sends, and the decode itself is limited to [`MAX_EDGE`]
/// on each side and a bounded allocation, so a malformed or enormous image can
/// neither be huge nor take long. Only a JPEG is a picture: the media type
/// names one, and bytes another format happens to encode are not it.
///
/// The whole JPEG is decoded as validation. Callers on a Tokio worker run the
/// call through `tokio::task::spawn_blocking` rather than downgrading it to a
/// header check.
fn decoded_jpeg_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.is_empty() || bytes.len() > MAX_PICTURE_BYTES {
        return None;
    }
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    if reader.format() != Some(image::ImageFormat::Jpeg) {
        return None;
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_EDGE);
    limits.max_image_height = Some(MAX_EDGE);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    reader.limits(limits);
    let picture = reader.decode().ok()?;

    Some((picture.width(), picture.height()))
}

/// Encodes one screen's pixels as the JPEG a Model reads.
///
/// The picture keeps its aspect ratio and shrinks until its longest edge is
/// [`MAX_EDGE`]; the returned size remembers the display it came from, which is
/// what [`Picture::to_screen`] needs to map an answer back.
pub fn encode_picture(rgb: &[u8], width: u32, height: u32) -> Result<Picture, PictureError> {
    let expected = width as usize * height as usize * 3;
    if rgb.len() != expected {
        return Err(PictureError::Pixels(rgb.len(), expected));
    }
    encode_picture_owned(rgb.to_vec(), width, height)
}

/// Encodes one screen's pixels as the JPEG a Model reads, taking ownership of
/// the frame.
///
/// This is [`encode_picture`] without the copy of the whole RGB frame into the
/// encoder: a caller that built `rgb` for this capture hands it over. The
/// output is byte-for-byte the same JPEG as [`encode_picture`] for the same
/// pixels and size.
pub fn encode_picture_owned(
    rgb: Vec<u8>,
    width: u32,
    height: u32,
) -> Result<Picture, PictureError> {
    encode_with_limits(rgb, width, height, MAX_EDGE, MAX_PICTURE_BYTES)
}

/// Encodes one screen's pixels as the small JPEG a User's window strip reads.
///
/// The aspect ratio is preserved and the longest edge is capped at
/// [`PREVIEW_MAX_EDGE`]. This is separate from the Model picture so a preview
/// can never enter the Model's context.
pub fn encode_preview_picture(
    rgb: &[u8],
    width: u32,
    height: u32,
) -> Result<Picture, PictureError> {
    let expected = width as usize * height as usize * 3;
    if rgb.len() != expected {
        return Err(PictureError::Pixels(rgb.len(), expected));
    }
    encode_preview_picture_owned(rgb.to_vec(), width, height)
}

/// Encodes one screen's pixels as a User's window preview, taking ownership of
/// the frame. The output matches [`encode_preview_picture`] byte for byte.
pub fn encode_preview_picture_owned(
    rgb: Vec<u8>,
    width: u32,
    height: u32,
) -> Result<Picture, PictureError> {
    encode_with_limits(
        rgb,
        width,
        height,
        PREVIEW_MAX_EDGE,
        PREVIEW_MAX_PICTURE_BYTES,
    )
}

/// The shared bounded JPEG encoder for Model pictures and User previews.
fn encode_with_limits(
    rgb: Vec<u8>,
    width: u32,
    height: u32,
    max_edge: u32,
    max_bytes: usize,
) -> Result<Picture, PictureError> {
    let expected = width as usize * height as usize * 3;
    if rgb.len() != expected {
        return Err(PictureError::Pixels(rgb.len(), expected));
    }
    if width == 0 || height == 0 {
        return Err(PictureError::Encoding(
            "the screen has no pixels".to_owned(),
        ));
    }
    let frame = image::RgbImage::from_raw(width, height, rgb).ok_or_else(|| {
        PictureError::Encoding("the screen's pixels do not fit its size".to_owned())
    })?;
    let (target_width, target_height) = fit_within(width, height, max_edge);
    let frame = if (target_width, target_height) == (width, height) {
        frame
    } else {
        image::imageops::resize(
            &frame,
            target_width,
            target_height,
            image::imageops::FilterType::Triangle,
        )
    };
    let mut bytes = Vec::new();
    let mut quality = QUALITY;
    loop {
        bytes.clear();
        let mut encoder =
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, quality.max(30));
        encoder
            .encode_image(&frame)
            .map_err(|error| PictureError::Encoding(error.to_string()))?;
        if bytes.len() <= max_bytes || quality <= 30 {
            break;
        }
        quality -= 20;
    }
    if bytes.len() > max_bytes {
        return Err(PictureError::TooLarge {
            size: bytes.len(),
            limit: max_bytes,
        });
    }
    Ok(Picture {
        media_type: MEDIA_TYPE,
        bytes: bytes.into(),
        width: target_width,
        height: target_height,
        display_width: width,
        display_height: height,
    })
}

/// One encoded picture and whether its raw pixels were black.
///
/// A caller that needs [`is_black`] checks the raw RGB frame before encoding,
/// instead of decoding the whole JPEG afterwards.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapturedPicture {
    /// The bounded JPEG picture made from the pixels.
    pub picture: Picture,
    /// Every raw pixel was black before encoding.
    pub black: bool,
}

/// Encodes a captured RGB frame and records whether its raw pixels were black.
///
/// The raw check reads the pixels in place before [`encode_picture_owned`]
/// consumes the frame.
pub fn encode_captured(
    rgb: Vec<u8>,
    width: u32,
    height: u32,
) -> Result<CapturedPicture, PictureError> {
    let black = is_rgb_black(&rgb);
    let picture = encode_picture_owned(rgb, width, height)?;
    Ok(CapturedPicture { picture, black })
}

/// Decodes one workspace image and encodes it through the same bounded JPEG
/// pipeline as a screenshot.
///
/// The source bytes are already limited by the file tool. The decode has its
/// own allocation bound so a small compressed image cannot expand without
/// limit; the returned picture keeps the screenshot's edge and byte limits.
/// This is the one adapter from the domain's recognized [`PictureFormat`] to
/// the image codec; callers that render a file pass it in as their encoder.
///
/// [`PictureFormat`]: neha::computer::PictureFormat
pub fn encode_image(
    bytes: &[u8],
    format: neha::computer::PictureFormat,
) -> Result<Picture, String> {
    let format = image_format(format);
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let decoded = reader
        .decode()
        .map_err(|error| format!("the image could not be decoded: {error}"))?;
    let width = decoded.width();
    let height = decoded.height();
    let rgb = decoded.to_rgb8();
    encode_picture_owned(rgb.into_raw(), width, height).map_err(|error| match error {
        PictureError::TooLarge { size, limit } => {
            format!("the image's picture is {size} bytes, larger than {limit}")
        }
        error => format!("the image could not be encoded: {error}"),
    })
}

/// Maps the domain's recognized raster format to the decoder's own.
///
/// The domain owns recognition ([`neha::computer::picture_format`]) and this
/// one function owns the translation, so a decoder reader, a vision encode, and
/// a header sniff can never disagree about which codec reads which format.
fn image_format(format: neha::computer::PictureFormat) -> image::ImageFormat {
    match format {
        neha::computer::PictureFormat::Png => image::ImageFormat::Png,
        neha::computer::PictureFormat::Jpeg => image::ImageFormat::Jpeg,
        neha::computer::PictureFormat::WebP => image::ImageFormat::WebP,
        neha::computer::PictureFormat::Gif => image::ImageFormat::Gif,
    }
}

/// The longest edge a picture sent to a vision Model keeps, in pixels.
///
/// A vision Model reads more pixels than a screenshot mapping needs; these
/// pictures are never used to map coordinates back to a display.
pub const VISION_MAX_EDGE: u32 = 1568;

/// The largest vision picture this build encodes, in bytes.
///
/// A picture is re-encoded or shrunk until it fits; a source that cannot fit
/// even small is an error rather than an oversized request.
pub const VISION_MAX_PICTURE_BYTES: usize = 300 * 1024;

/// The longest edge a source image may have when it is decoded for vision.
///
/// A phone photo is larger than the picture a Model reads, but a decoder must
/// still be bounded: a small compressed image can expand without limit.
pub const VISION_SOURCE_MAX_EDGE: u32 = 16_384;

/// The most pixels a source image may have when it is decoded for vision.
///
/// Forty megapixels is above every still camera this build expects and far
/// below what a decompression bomb or a distorted canvas declares. The byte
/// bound alone cannot refuse those: a few kilobytes can declare gigapixels, and
/// decoding them would exhaust the machine. A caller compares a header's
/// declared size against this before it spends a decode.
pub const VISION_SOURCE_MAX_PIXELS: u64 = 40_000_000;

/// The largest allocation one bounded vision decode may ask for.
const VISION_DECODE_ALLOC: u64 = 128 * 1024 * 1024;

/// The JPEG quality a vision picture is first encoded at.
const VISION_QUALITY: u8 = 82;

/// The lowest JPEG quality a vision picture degrades to before it shrinks.
const VISION_MIN_QUALITY: u8 = 42;

/// The longest edge a fallback original JPEG may have when it is read.
///
/// The standard cache is always within [`VISION_MAX_EDGE`]. When standardization
/// fails, the plan allows the original JPEG of at most
/// [`VISION_FALLBACK_MAX_BYTES`] to stand in for it; a larger edge than this is
/// refused so a decoder never allocates without bound.
const VISION_FALLBACK_MAX_EDGE: u32 = 4096;

/// The largest original JPEG that may stand in for a standard vision picture.
pub const VISION_FALLBACK_MAX_BYTES: usize = 2 * 1024 * 1024;

/// The JPEG orientation stored in an image's EXIF metadata.
///
/// The decoder reports the rotation the pixels still need, so the oriented
/// picture is the one the User sees and the one a vision Model should read.
fn decode_with_orientation(
    bytes: &[u8],
    format: image::ImageFormat,
    max_edge: u32,
    max_alloc: u64,
    max_bytes: usize,
) -> Result<(image::DynamicImage, image::metadata::Orientation), String> {
    if bytes.is_empty() {
        return Err("the image is empty".to_owned());
    }
    if bytes.len() > max_bytes {
        return Err(format!(
            "the image is {} bytes, larger than {max_bytes}",
            bytes.len()
        ));
    }
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(max_edge);
    limits.max_image_height = Some(max_edge);
    limits.max_alloc = Some(max_alloc);
    reader.limits(limits);
    let mut decoder = reader
        .into_decoder()
        .map_err(|error| format!("the image could not be decoded: {error}"))?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut decoded = image::DynamicImage::from_decoder(decoder)
        .map_err(|error| format!("the image could not be decoded: {error}"))?;
    decoded.apply_orientation(orientation);
    Ok((decoded, orientation))
}

/// The size a vision picture keeps once its longest edge is capped.
fn vision_fit(width: u32, height: u32) -> (u32, u32) {
    let longest = width.max(height);
    if longest <= VISION_MAX_EDGE {
        return (width, height);
    }
    let scale = f64::from(VISION_MAX_EDGE) / f64::from(longest);
    (
        ((f64::from(width) * scale).round() as u32).max(1),
        ((f64::from(height) * scale).round() as u32).max(1),
    )
}

/// Encodes the JPEG bytes of one vision picture, degrading quality and then
/// size until it fits the standard vision budget.
fn encode_vision_jpeg(
    source: &image::RgbImage,
    display_width: u32,
    display_height: u32,
) -> Result<Picture, String> {
    let mut width = source.width();
    let mut height = source.height();
    loop {
        let frame: std::borrow::Cow<'_, image::RgbImage> =
            if (width, height) == (source.width(), source.height()) {
                std::borrow::Cow::Borrowed(source)
            } else {
                std::borrow::Cow::Owned(image::imageops::resize(
                    source,
                    width,
                    height,
                    image::imageops::FilterType::Triangle,
                ))
            };
        let mut quality = VISION_QUALITY;
        loop {
            let mut bytes = Vec::new();
            let mut encoder =
                image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, quality);
            encoder
                .encode_image(frame.as_ref())
                .map_err(|error| format!("the picture could not be encoded: {error}"))?;
            if bytes.len() <= VISION_MAX_PICTURE_BYTES {
                return Ok(Picture {
                    media_type: MEDIA_TYPE,
                    bytes: bytes.into(),
                    width,
                    height,
                    display_width,
                    display_height,
                });
            }
            if quality <= VISION_MIN_QUALITY {
                break;
            }
            quality = quality.saturating_sub(10).max(VISION_MIN_QUALITY);
        }
        if width <= 256 && height <= 256 {
            return Err(format!(
                "the vision picture stays larger than {VISION_MAX_PICTURE_BYTES} bytes"
            ));
        }
        width = (width * 3 / 4).max(1);
        height = (height * 3 / 4).max(1);
    }
}

/// Encodes one recognized raster image as the standard JPEG a vision Model reads.
///
/// The source may be a PNG, JPEG, WebP, or GIF; its EXIF orientation is
/// applied, its longest edge is capped at [`VISION_MAX_EDGE`], and it is
/// re-encoded at JPEG quality 82 (lower when needed) until it fits within
/// [`VISION_MAX_PICTURE_BYTES`]. The returned picture's width and height are
/// the encoded size and its display size is the orientation-corrected source
/// size.
pub fn encode_vision(bytes: &[u8]) -> Result<Picture, String> {
    let format = neha::computer::picture_format(bytes)
        .ok_or_else(|| "the image is not a PNG, JPEG, WebP, or GIF".to_owned())?;
    let format = image_format(format);
    let (decoded, _) = decode_with_orientation(
        bytes,
        format,
        VISION_SOURCE_MAX_EDGE,
        VISION_DECODE_ALLOC,
        usize::MAX,
    )?;
    let display_width = decoded.width();
    let display_height = decoded.height();
    if display_width == 0 || display_height == 0 {
        return Err("the image has no pixels".to_owned());
    }
    let (target_width, target_height) = vision_fit(display_width, display_height);
    let rgb = flatten_alpha(decoded);
    let frame = if (target_width, target_height) == (display_width, display_height) {
        rgb
    } else {
        image::imageops::resize(
            &rgb,
            target_width,
            target_height,
            image::imageops::FilterType::Triangle,
        )
    };
    encode_vision_jpeg(&frame, display_width, display_height)
}

/// Reads the size an image's header declares, without decoding its pixels.
///
/// Callers decide what a source may cost before they spend a decode on it: a
/// few compressed kilobytes can declare gigapixels, so a caller compares the
/// answer against [`VISION_SOURCE_MAX_EDGE`] and [`VISION_SOURCE_MAX_PIXELS`].
/// That is why this is deliberately uncapped and still answers for a source the
/// vision pipeline refuses; bytes no recognized raster starts with, an empty
/// slice, or a header that does not parse yield `None`.
#[must_use]
pub fn sniff_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.is_empty() {
        return None;
    }
    let format = image_format(neha::computer::picture_format(bytes)?);
    image::ImageReader::with_format(std::io::Cursor::new(bytes), format)
        .into_dimensions()
        .ok()
        .filter(|&(width, height)| width > 0 && height > 0)
}

/// Composites transparency onto white before JPEG drops the alpha channel.
///
/// JPEG has no alpha. Letting `to_rgb8` discard it turns transparent black
/// pixels black, which can swallow dark text drawn over a transparent canvas.
/// Opaque images keep the direct conversion; translucent pixels blend with
/// white so the Model sees the same surface a viewer paints behind them.
fn flatten_alpha(decoded: image::DynamicImage) -> image::RgbImage {
    if !decoded.color().has_alpha() {
        return decoded.to_rgb8();
    }
    let rgba = decoded.to_rgba8();
    let mut rgb = image::RgbImage::new(rgba.width(), rgba.height());
    for (source, target) in rgba.pixels().zip(rgb.pixels_mut()) {
        let alpha = u32::from(source[3]);
        for channel in 0..3 {
            let value = u32::from(source[channel]) * alpha + 255 * (255 - alpha);
            target[channel] = ((value + 127) / 255) as u8;
        }
    }
    rgb
}

/// Reads a standard vision cache or fallback original JPEG into a picture.
///
/// The standard cache is a JPEG within [`VISION_MAX_EDGE`] and
/// [`VISION_MAX_PICTURE_BYTES`]. A fallback original may be larger in both
/// bounds, up to `VISION_FALLBACK_MAX_EDGE` and
/// [`VISION_FALLBACK_MAX_BYTES`], and its EXIF orientation is applied so the
/// Model reads the same orientation a viewer shows. An oriented source is
/// re-encoded so the returned bytes' own dimensions match the Picture.
/// Non-JPEG bytes and bytes outside those bounds yield `None`.
#[must_use]
pub fn vision_from_jpeg(bytes: Vec<u8>) -> Option<Picture> {
    if neha::computer::picture_format(&bytes) != Some(neha::computer::PictureFormat::Jpeg) {
        return None;
    }
    let (decoded, orientation) = decode_with_orientation(
        &bytes,
        image::ImageFormat::Jpeg,
        VISION_FALLBACK_MAX_EDGE,
        VISION_DECODE_ALLOC,
        VISION_FALLBACK_MAX_BYTES,
    )
    .ok()?;
    let width = decoded.width();
    let height = decoded.height();
    if width == 0 || height == 0 || width > VISION_FALLBACK_MAX_EDGE.max(VISION_MAX_EDGE) {
        return None;
    }
    if orientation == image::metadata::Orientation::NoTransforms {
        return Some(Picture {
            media_type: MEDIA_TYPE,
            bytes: bytes.into(),
            width,
            height,
            display_width: width,
            display_height: height,
        });
    }

    // The source bytes still carry EXIF orientation. Re-encode the oriented
    // pixels so the returned JPEG's own dimensions always match the Picture,
    // rather than relying on every consumer to apply that metadata again.
    let rgb = decoded.to_rgb8();
    encode_vision_jpeg(&rgb, width, height).ok()
}

/// Reads a cached vision JPEG from its header without decoding its pixels.
///
/// The dimensions are the orientation-corrected display size. The bytes stay
/// untouched, including their EXIF marker, so a cache hit remains a cheap read
/// for the common standard JPEG, which already has no orientation transform.
#[must_use]
pub fn vision_from_jpeg_header(bytes: Vec<u8>) -> Option<Picture> {
    if bytes.len() > VISION_FALLBACK_MAX_BYTES
        || neha::computer::picture_format(&bytes) != Some(neha::computer::PictureFormat::Jpeg)
    {
        return None;
    }
    let (width, height) = {
        let mut reader =
            image::ImageReader::with_format(std::io::Cursor::new(&bytes), image::ImageFormat::Jpeg);
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(VISION_FALLBACK_MAX_EDGE);
        limits.max_image_height = Some(VISION_FALLBACK_MAX_EDGE);
        limits.max_alloc = Some(VISION_DECODE_ALLOC);
        reader.limits(limits);
        let mut decoder = reader.into_decoder().ok()?;
        let (width, height) = decoder.dimensions();
        let orientation = decoder
            .orientation()
            .unwrap_or(image::metadata::Orientation::NoTransforms);
        let swap = matches!(
            orientation,
            image::metadata::Orientation::Rotate90
                | image::metadata::Orientation::Rotate270
                | image::metadata::Orientation::Rotate90FlipH
                | image::metadata::Orientation::Rotate270FlipH
        );
        if swap {
            (height, width)
        } else {
            (width, height)
        }
    };
    if width == 0
        || height == 0
        || width > VISION_FALLBACK_MAX_EDGE
        || height > VISION_FALLBACK_MAX_EDGE
    {
        return None;
    }
    Some(Picture {
        media_type: MEDIA_TYPE,
        bytes: bytes.into(),
        width,
        height,
        display_width: width,
        display_height: height,
    })
}

/// Returns the size a display's picture has once its longest edge is capped.
#[must_use]
pub fn fit(width: u32, height: u32) -> (u32, u32) {
    fit_within(width, height, MAX_EDGE)
}

/// Returns the size a picture keeps once its longest edge is capped.
fn fit_within(width: u32, height: u32, max_edge: u32) -> (u32, u32) {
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

#[cfg(test)]
mod tests {
    use image::ImageEncoder as _;

    use super::{
        MAX_EDGE, MAX_PICTURE_BYTES, PREVIEW_MAX_EDGE, PREVIEW_MAX_PICTURE_BYTES, Picture,
        VISION_MAX_EDGE, VISION_MAX_PICTURE_BYTES, VISION_SOURCE_MAX_EDGE,
        VISION_SOURCE_MAX_PIXELS, encode_captured, encode_picture, encode_picture_owned,
        encode_preview_picture, encode_preview_picture_owned, encode_vision, fit, from_encoded,
        from_jpeg, is_black, is_blank, is_rgb_black, is_rgb_blank, sniff_dimensions,
        vision_from_jpeg, vision_from_jpeg_header,
    };

    /// A display's pixels with one red pixel at `(x, y)` and black elsewhere.
    fn with_red_pixel(width: u32, height: u32, x: u32, y: u32) -> Vec<u8> {
        let mut rgb = vec![0u8; width as usize * height as usize * 3];
        let index = (y as usize * width as usize + x as usize) * 3;
        rgb[index] = 0xff;
        rgb
    }

    /// A display's pixels with a red square whose center is `(x, y)`.
    ///
    /// A single pixel does not survive shrinking (and would make a flaky
    /// assertion); a square does, and the center is what a Model would answer.
    fn with_red_square(width: u32, height: u32, x: u32, y: u32, size: u32) -> Vec<u8> {
        let mut rgb = vec![0u8; width as usize * height as usize * 3];
        for row in y.saturating_sub(size / 2)..=y.saturating_add(size / 2) {
            for column in x.saturating_sub(size / 2)..=x.saturating_add(size / 2) {
                if row < height && column < width {
                    let index = (row as usize * width as usize + column as usize) * 3;
                    rgb[index] = 0xff;
                }
            }
        }
        rgb
    }

    fn decoded(picture: &Picture) -> image::RgbImage {
        image::load_from_memory(&picture.bytes)
            .expect("the picture is a JPEG")
            .to_rgb8()
    }

    #[test]
    fn a_screen_that_fits_is_encoded_at_its_own_size() {
        let picture = encode_picture(&with_red_pixel(1280, 800, 100, 50), 1280, 800)
            .expect("a picture is made");
        assert_eq!((picture.width, picture.height), (1280, 800));
        assert_eq!(picture.media_type, "image/jpeg");
        assert_eq!(picture.scale(), 1.0);
        assert!(picture.bytes.len() < MAX_PICTURE_BYTES);
        assert_eq!(&picture.bytes[..2], &[0xff, 0xd8], "JPEG start of image");
        let frame = decoded(&picture);
        assert_eq!(frame.dimensions(), (1280, 800));
        // A red pixel stays red where the Model answers with its coordinate.
        let pixel = frame.get_pixel(100, 50);
        assert!(pixel[0] > 200, "the red pixel survived encoding: {pixel:?}");
    }

    #[test]
    fn a_larger_screen_shrinks_and_its_answers_map_back() {
        let picture = encode_picture(&with_red_square(2560, 1600, 1200, 700, 160), 2560, 1600)
            .expect("a picture is made");
        assert_eq!((picture.width, picture.height), (1280, 800));
        assert_eq!(picture.scale(), 2.0);
        assert_eq!(picture.to_screen(0, 0), (0, 0));
        // Halfway across the picture is halfway across the display.
        assert_eq!(picture.to_screen(640, 400), (1280, 800));
        // An answer past the edge asks for the edge, not for nothing.
        assert_eq!(picture.to_screen(5000, 5000), (2559, 1599));
        let frame = decoded(&picture);
        assert_eq!(frame.dimensions(), (1280, 800));
        let pixel = frame.get_pixel(600, 350);
        assert!(
            pixel[0] > 200,
            "the red square survived resizing: {pixel:?}"
        );
    }

    #[test]
    fn a_wide_screen_keeps_its_shape() {
        assert_eq!(fit(1920, 1080), (1280, 720));
        assert_eq!(fit(800, 600), (800, 600));
        assert_eq!(fit(1, 4000), (1, 1280));
    }

    #[test]
    fn a_preview_keeps_landscape_and_portrait_shapes_within_its_budgets() {
        for (width, height, expected) in [
            (2560, 1600, (640, 400)),
            (1600, 2560, (400, 640)),
            (640, 480, (640, 480)),
        ] {
            let rgb = with_red_square(width, height, width / 2, height / 2, 80);
            let preview = encode_preview_picture(&rgb, width, height).expect("a preview");
            assert_eq!((preview.width, preview.height), expected);
            assert!(preview.width <= PREVIEW_MAX_EDGE);
            assert!(preview.height <= PREVIEW_MAX_EDGE);
            assert!(preview.bytes.len() <= PREVIEW_MAX_PICTURE_BYTES);
            assert_eq!(
                (preview.display_width, preview.display_height),
                (width, height)
            );
            assert_eq!(decoded(&preview).dimensions(), expected);
        }
    }

    #[test]
    fn a_noisy_preview_degrades_quality_and_owned_encoding_matches_borrowed() {
        let rgb = noisy_rgb(1920, 1080);
        let borrowed = encode_preview_picture(&rgb, 1920, 1080).expect("a preview");
        let owned = encode_preview_picture_owned(rgb, 1920, 1080).expect("a preview");
        assert_eq!(owned, borrowed);
        assert_eq!((owned.width, owned.height), (640, 360));
        assert!(owned.bytes.len() <= PREVIEW_MAX_PICTURE_BYTES);
        assert_eq!(decoded(&owned).dimensions(), (640, 360));
    }

    #[test]
    fn pixels_that_do_not_match_their_size_are_refused() {
        let error = encode_picture(&[0, 0, 0], 2, 2).expect_err("a short frame");
        assert!(error.to_string().contains("not 12"), "{error}");
    }

    #[test]
    fn an_all_black_frame_is_recognized() {
        let black = encode_picture(&[0; 12], 2, 2).expect("a black frame");
        assert!(is_black(&black));
        assert!(is_blank(&black));

        let white = encode_picture(&[255; 12], 2, 2).expect("a white frame");
        assert!(!is_black(&white));
        assert!(is_blank(&white));

        let painted = encode_picture(&with_red_pixel(2, 2, 1, 1), 2, 2).expect("a painted frame");
        assert!(!is_black(&painted));
        assert!(!is_blank(&painted));
    }

    #[test]
    fn raw_rgb_predicates_match_the_decoded_picture_predicates() {
        // Every fixture is a frame whose uniform or clearly painted pixels
        // survive JPEG encoding, so the pre-encoding and post-decoding checks
        // must agree on both predicates.
        let frames = [
            (vec![0; 12], 2, 2),
            (vec![255; 12], 2, 2),
            ([10, 80, 200].repeat(4), 2, 2),
            (with_red_square(4, 4, 2, 2, 2), 4, 4),
            (with_red_pixel(2, 2, 1, 1), 2, 2),
        ];
        for (rgb, width, height) in frames {
            let picture = encode_picture(&rgb, width, height).expect("a picture is made");
            assert_eq!(
                is_rgb_blank(&rgb),
                is_blank(&picture),
                "blank agrees for {width}x{height} {rgb:?}"
            );
            assert_eq!(
                is_rgb_black(&rgb),
                is_black(&picture),
                "black agrees for {width}x{height} {rgb:?}"
            );
        }
    }

    #[test]
    fn raw_rgb_predicates_scan_every_pixel_and_fail_closed() {
        assert!(is_rgb_blank(&[]));
        assert!(is_rgb_black(&[]));
        // A frame whose byte length is not whole pixels fails closed.
        assert!(is_rgb_blank(&[1, 2]));
        assert!(is_rgb_black(&[0, 0]));

        let mut uniform = vec![10u8; 3 * 100];
        assert!(is_rgb_blank(&uniform));
        assert!(!is_rgb_black(&uniform));
        // The last pixel still decides blankness.
        uniform[3 * 100 - 1] = 11;
        assert!(!is_rgb_blank(&uniform));

        let mut black = vec![0u8; 3 * 100];
        assert!(is_rgb_black(&black));
        // The last pixel still decides blackness.
        black[3 * 100 - 1] = 1;
        assert!(!is_rgb_black(&black));
    }

    #[test]
    fn owned_encoding_preserves_the_borrowed_output_and_raw_predicates() {
        let rgb = noisy_rgb(64, 32);
        let borrowed = encode_picture(&rgb, 64, 32).expect("a picture is made");
        let captured = encode_captured(rgb.clone(), 64, 32).expect("a picture is made");
        assert_eq!(
            borrowed, captured.picture,
            "taking ownership produces the same JPEG and sizes"
        );
        assert_eq!(captured.black, is_rgb_black(&rgb));
        assert!(!captured.black);

        let owned = encode_picture_owned(rgb, 64, 32).expect("a picture is made");
        assert_eq!(owned, borrowed);
    }

    #[test]
    fn only_a_bounded_decodable_jpeg_is_a_picture() {
        let picture = encode_picture(&with_red_pixel(2, 2, 1, 1), 2, 2).expect("a picture");
        let accepted = from_encoded(
            "image/jpeg",
            picture.bytes.to_vec(),
            picture.width,
            picture.height,
            picture.display_width,
            picture.display_height,
        )
        .expect("the encoded picture is one this build reads");
        assert_eq!((accepted.width, accepted.height), (2, 2));

        // A media type this build does not make is not a picture.
        assert!(
            from_encoded("image/png", picture.bytes.to_vec(), 2, 2, 2, 2).is_none(),
            "the media type must name a JPEG"
        );
        // The JPEG start of image is not a picture: the bytes must decode.
        assert!(
            from_encoded("image/jpeg", vec![0xff, 0xd8, 0xff, 0xd9], 2, 2, 2, 2).is_none(),
            "a prefix that does not decode is no picture"
        );
        // A declared size outside the bounds is refused before any decode.
        assert!(
            from_encoded("image/jpeg", picture.bytes.to_vec(), MAX_EDGE + 1, 2, 2, 2).is_none(),
            "an oversized picture is refused"
        );
        assert!(
            from_encoded("image/jpeg", picture.bytes.to_vec(), 0, 0, 2, 2).is_none(),
            "a picture with no pixels is refused"
        );
    }

    #[test]
    fn a_jpeg_without_complete_pixels_is_still_refused() {
        // The headers decode to the declared size, but the Huffman tables the
        // scan needs are absent. The full decode validation must still refuse
        // it instead of trusting the headers' dimensions.
        let complete = encode_picture(&noisy_rgb(64, 32), 64, 32).expect("a picture");
        let corrupt = jpeg_without_huffman_tables(&complete.bytes);
        let reader = image::ImageReader::new(std::io::Cursor::new(&corrupt))
            .with_guessed_format()
            .expect("a JPEG reader");
        assert_eq!(
            reader.into_dimensions().expect("the headers decode"),
            (64, 32),
            "a header-only reader accepts the declared size"
        );
        assert!(
            from_encoded("image/jpeg", corrupt.clone(), 64, 32, 64, 32).is_none(),
            "a JPEG whose scan data does not decode is refused"
        );
        assert!(
            from_jpeg(corrupt).is_none(),
            "a recorded picture is refused when its pixels do not decode"
        );
    }

    #[test]
    fn the_largest_picture_this_computer_makes_decodes() {
        let (width, height) = (MAX_EDGE, MAX_EDGE / 2);
        let picture = encode_picture(&with_red_pixel(width, height, 10, 10), width, height)
            .expect("a picture");
        assert!(
            from_encoded(
                "image/jpeg",
                picture.bytes.to_vec(),
                picture.width,
                picture.height,
                picture.display_width,
                picture.display_height,
            )
            .is_some(),
            "a picture at the bounds must decode within the decode limits"
        );
    }

    /// A deterministic noisy RGB frame so the encoded JPEG carries real size.
    fn noisy_rgb(width: u32, height: u32) -> Vec<u8> {
        let mut state = 0x2545_f491_4f6c_dd1d_u64;
        let mut rgb = Vec::with_capacity(width as usize * height as usize * 3);
        for _ in 0..width as usize * height as usize {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            rgb.extend_from_slice(&[(state >> 24) as u8, (state >> 16) as u8, state as u8]);
        }
        rgb
    }

    fn png_bytes(rgb: &[u8], width: u32, height: u32) -> Vec<u8> {
        let frame = image::RgbImage::from_raw(width, height, rgb.to_vec()).unwrap();
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(
                frame.as_raw(),
                width,
                height,
                image::ExtendedColorType::Rgb8,
            )
            .unwrap();
        bytes
    }

    /// A PNG whose IHDR declares `width` by `height` without storing pixels.
    ///
    /// A header is all [`sniff_dimensions`] reads, so a bomb can be described
    /// in a few dozen bytes; building a real 48-megapixel buffer here would
    /// cost the test the very allocation the production path refuses.
    fn png_header(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        // 8 bits per channel, RGB, deflate, filter 0, no interlace.
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        bytes.extend_from_slice(&13_u32.to_be_bytes());
        bytes.extend_from_slice(b"IHDR");
        bytes.extend_from_slice(&ihdr);
        bytes.extend_from_slice(&png_crc(b"IHDR", &ihdr).to_be_bytes());
        // A decoder reads until the first IDAT, so the header needs one present
        // even though it declares no compressed rows.
        bytes.extend_from_slice(&0_u32.to_be_bytes());
        bytes.extend_from_slice(b"IDAT");
        bytes.extend_from_slice(&png_crc(b"IDAT", &[]).to_be_bytes());
        bytes
    }

    /// The CRC-32 an image chunk carries over its kind and contents.
    fn png_crc(kind: &[u8], contents: &[u8]) -> u32 {
        let mut crc = flate2::Crc::new();
        crc.update(kind);
        crc.update(contents);
        crc.sum()
    }

    /// Prefixes a JPEG with an EXIF orientation entry, as a camera writes it.
    fn with_exif_orientation(jpeg: &[u8], orientation: u16) -> Vec<u8> {
        assert_eq!(&jpeg[..2], &[0xff, 0xd8], "a JPEG start of image");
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

    /// Keeps a JPEG's metadata and start-of-scan header, but no pixel data.
    fn jpeg_header_without_pixels(jpeg: &[u8]) -> Vec<u8> {
        let mut at = 2;
        while at + 4 <= jpeg.len() {
            if jpeg[at] != 0xff {
                at += 1;
                continue;
            }
            let marker = jpeg[at + 1];
            if marker == 0xda {
                let segment = u16::from_be_bytes([jpeg[at + 2], jpeg[at + 3]]) as usize;
                return jpeg[..at + 2 + segment].to_vec();
            }
            at += 2 + u16::from_be_bytes([jpeg[at + 2], jpeg[at + 3]]) as usize;
        }
        panic!("a JPEG start-of-scan header");
    }

    /// Keeps a JPEG's headers and scan, but drops every Huffman table segment.
    fn jpeg_without_huffman_tables(jpeg: &[u8]) -> Vec<u8> {
        let mut bytes = jpeg[..2].to_vec();
        let mut at = 2;
        while at + 4 <= jpeg.len() {
            if jpeg[at] != 0xff {
                at += 1;
                continue;
            }
            let marker = jpeg[at + 1];
            if marker == 0xda {
                bytes.extend_from_slice(&jpeg[at..]);
                return bytes;
            }
            let length = u16::from_be_bytes([jpeg[at + 2], jpeg[at + 3]]) as usize;
            let end = at + 2 + length;
            if marker != 0xc4 {
                bytes.extend_from_slice(&jpeg[at..end]);
            }
            at = end;
        }
        panic!("a JPEG start-of-scan marker");
    }

    #[test]
    fn a_vision_picture_is_capped_and_fits_its_budget() {
        let (width, height) = (2560, 1600);
        let png = png_bytes(&noisy_rgb(width, height), width, height);
        let picture = encode_vision(&png).expect("the PNG becomes a vision picture");
        assert_eq!(picture.media_type, "image/jpeg");
        assert_eq!(
            (picture.display_width, picture.display_height),
            (width, height)
        );
        assert!(picture.width.max(picture.height) <= VISION_MAX_EDGE);
        assert_eq!(
            (u64::from(picture.width) * u64::from(height))
                .abs_diff(u64::from(picture.height) * u64::from(width)),
            0,
            "the picture keeps the source's aspect ratio: {}x{}",
            picture.width,
            picture.height
        );
        assert!(
            picture.bytes.len() <= VISION_MAX_PICTURE_BYTES,
            "the noisy picture shrank into the budget: {} bytes",
            picture.bytes.len()
        );
        assert_eq!(&picture.bytes[..2], &[0xff, 0xd8], "JPEG start of image");
        let frame = decoded(&picture);
        assert_eq!(frame.dimensions(), (picture.width, picture.height));
    }

    #[test]
    fn a_vision_picture_applies_exif_orientation() {
        // Left red, right blue. Orientation 6 rotates 90 degrees clockwise, so
        // the red half becomes the top half of a tall picture.
        let (width, height) = (64, 32);
        let mut rgb = vec![0u8; width as usize * height as usize * 3];
        for y in 0..height {
            for x in 0..width {
                let index = (y as usize * width as usize + x as usize) * 3;
                if x < width / 2 {
                    rgb[index] = 0xff;
                } else {
                    rgb[index + 2] = 0xff;
                }
            }
        }
        let jpeg = with_exif_orientation(
            &encode_picture(&rgb, width, height).expect("a JPEG").bytes,
            6,
        );

        let picture = encode_vision(&jpeg).expect("the rotated JPEG is a vision picture");
        assert_eq!((picture.width, picture.height), (32, 64));
        assert_eq!((picture.display_width, picture.display_height), (32, 64));
        let frame = decoded(&picture);
        let top = frame.get_pixel(16, 8);
        let bottom = frame.get_pixel(16, 56);
        assert!(
            top[0] > 150 && top[2] < 100,
            "the red half rose to the top: {top:?}"
        );
        assert!(
            bottom[2] > 150 && bottom[0] < 100,
            "the blue half fell to the bottom: {bottom:?}"
        );
    }

    #[test]
    fn a_vision_picture_flattens_transparency_onto_white() {
        let (width, height) = (64, 32);
        let mut rgba = vec![0u8; width as usize * height as usize * 4];
        for y in 0..height {
            for x in 0..width {
                let index = (y as usize * width as usize + x as usize) * 4;
                // Transparent black on the left must become white; opaque
                // black text on the right must stay dark.
                rgba[index + 3] = if x < width / 2 { 0 } else { 255 };
            }
        }
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&rgba, width, height, image::ExtendedColorType::Rgba8)
            .unwrap();

        let picture = encode_vision(&png).expect("the transparent PNG becomes a vision picture");
        let frame = decoded(&picture);
        let (mut left, mut right) = (0u32, 0u32);
        for (x, _y, pixel) in frame.enumerate_pixels() {
            if x < width / 2 {
                left += u32::from(pixel[0]);
            } else {
                right += u32::from(pixel[0]);
            }
        }
        assert!(
            left / (height * width / 2) > 220,
            "transparent pixels are white: {}",
            left / (height * width / 2)
        );
        assert!(
            right / (height * width / 2) < 80,
            "opaque dark text stays dark: {}",
            right / (height * width / 2)
        );
    }

    #[test]
    fn a_jpeg_fallback_keeps_its_orientation_and_bounds() {
        let (width, height) = (64, 32);
        let rgb = noisy_rgb(width, height);
        let jpeg = with_exif_orientation(
            &encode_picture(&rgb, width, height).expect("a JPEG").bytes,
            6,
        );
        let picture = vision_from_jpeg(jpeg).expect("the fallback JPEG is read");
        assert_eq!((picture.width, picture.height), (32, 64));
        assert_eq!((picture.display_width, picture.display_height), (32, 64));
        assert_eq!(picture.media_type, "image/jpeg");
        assert_eq!(
            decoded(&picture).dimensions(),
            (picture.width, picture.height),
            "the returned JPEG's own pixels match its declared size"
        );

        let png = png_bytes(&rgb, width, height);
        assert!(
            vision_from_jpeg(png).is_none(),
            "only a JPEG is a vision cache or fallback"
        );
        assert!(vision_from_jpeg(vec![0xff, 0xd8, 0xff, 0xd9]).is_none());
        let mut oversized = vec![0xff, 0xd8, 0xff];
        oversized.resize(super::VISION_FALLBACK_MAX_BYTES + 1, 0);
        assert!(
            vision_from_jpeg(oversized).is_none(),
            "a fallback beyond two MiB is refused"
        );
        assert!(
            encode_vision(b"not an image").is_err(),
            "bytes no format recognizes are refused"
        );
    }

    #[test]
    fn a_cached_jpeg_reads_its_dimensions_and_orientation_from_the_header() {
        let (width, height) = (64, 32);
        let jpeg = encode_picture(&noisy_rgb(width, height), width, height)
            .expect("a JPEG")
            .bytes;
        for orientation in [6, 8] {
            let jpeg = with_exif_orientation(&jpeg, orientation);
            let header = jpeg_header_without_pixels(&jpeg);
            assert!(
                header.len() < jpeg.len(),
                "the fixture omits the pixel scan"
            );

            let picture = vision_from_jpeg_header(header.clone()).expect("the header is enough");
            assert_eq!((picture.width, picture.height), (32, 64));
            assert_eq!((picture.display_width, picture.display_height), (32, 64));
            assert_eq!(
                picture.bytes.as_ref(),
                header.as_slice(),
                "a cache hit keeps the cached bytes"
            );
        }
    }

    #[test]
    fn a_header_sniff_reads_a_real_picture_size() {
        let (width, height) = (4000, 3000);
        // A solid frame keeps the fixture cheap to encode at twelve megapixels.
        let source = png_bytes(
            &vec![0_u8; width as usize * height as usize * 3],
            width,
            height,
        );
        assert_eq!(
            sniff_dimensions(&source),
            Some((width, height)),
            "a twelve-megapixel source reports its own size"
        );
        assert!(u64::from(width) * u64::from(height) < VISION_SOURCE_MAX_PIXELS);
    }

    #[test]
    fn a_header_sniff_still_answers_for_a_source_the_pipeline_refuses() {
        // 8000x6000 is 48 megapixels: over the bound the vision path refuses.
        // The sniff must name it anyway, because the refusal is the caller's
        // decision and a sniff that returned `None` would be indistinguishable
        // from bytes no decoder reads.
        let (width, height) = (8000, 6000);
        let declared = u64::from(width) * u64::from(height);
        assert!(declared > VISION_SOURCE_MAX_PIXELS);
        assert_eq!(
            sniff_dimensions(&png_header(width, height)),
            Some((width, height)),
            "an oversized source is described, not hidden"
        );

        let (wide, tall) = (VISION_SOURCE_MAX_EDGE + 1, 2);
        assert_eq!(
            sniff_dimensions(&png_header(wide, tall)),
            Some((wide, tall)),
            "an over-long edge is described too"
        );
    }

    #[test]
    fn a_header_sniff_refuses_bytes_that_are_not_a_picture() {
        assert!(
            sniff_dimensions(b"").is_none(),
            "empty bytes declare nothing"
        );
        assert!(sniff_dimensions(b"not an image").is_none());
        assert!(
            sniff_dimensions(b"\x89PNG\r\n\x1a\n").is_none(),
            "a signature without a parsable header is no picture"
        );
        assert!(
            sniff_dimensions(&png_header(0, 0)).is_none(),
            "a header declaring no pixels is no picture"
        );
    }

    #[test]
    fn a_recorded_picture_decodes_to_its_own_size() {
        let picture = encode_picture(&with_red_pixel(3, 2, 1, 1), 3, 2).expect("a picture");
        let recorded = from_jpeg(picture.bytes.to_vec()).expect("the record's JPEG decodes");
        assert_eq!((recorded.width, recorded.height), (3, 2));
        assert_eq!(recorded.bytes, picture.bytes);
        assert!(
            from_jpeg(vec![0xff, 0xd8, 0xff, 0xd9]).is_none(),
            "recorded bytes that do not decode are no picture"
        );
    }
}
