//! The picture a Bot sees and the coordinates it touches.
//!
//! A Bot works from a JPEG of its screen, so the coordinates it answers with
//! are in that picture and not in the display. One place converts between the
//! two ([`Picture::to_screen`]), and one place turns pixels into the JPEG
//! ([`encode_picture`]), so a picture's scale and its clicks can never disagree.

/// The media type every picture has.
pub const MEDIA_TYPE: &str = "image/jpeg";

/// The longest edge a picture keeps, in pixels.
pub const MAX_EDGE: u32 = 1280;

/// The largest picture this Computer sends back, in bytes.
pub const MAX_PICTURE_BYTES: usize = 256 * 1024;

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

/// One picture of a screen, ready to be read by a Model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    /// The media type, always `image/jpeg`.
    pub media_type: &'static str,
    /// The JPEG bytes.
    pub bytes: Vec<u8>,
    /// The picture's width.
    pub width: u32,
    /// The picture's height.
    pub height: u32,
    /// The display width this picture was scaled from.
    pub display_width: u32,
    /// The display height this picture was scaled from.
    pub display_height: u32,
}

impl Picture {
    /// Returns the picture one Computer described on the wire, when its media
    /// type is one this build makes and its bytes are a JPEG this build reads.
    ///
    /// A sender copies the fields from a picture it made; a media type this
    /// build does not make, a declared size outside the picture bounds, or
    /// bytes that do not decode as a bounded JPEG are not pictures the loop can
    /// read, so they yield `None`.
    #[must_use]
    pub fn from_encoded(
        media_type: &str,
        bytes: Vec<u8>,
        width: u32,
        height: u32,
        display_width: u32,
        display_height: u32,
    ) -> Option<Self> {
        if media_type != MEDIA_TYPE
            || width == 0
            || height == 0
            || width > MAX_EDGE
            || height > MAX_EDGE
            || decoded_jpeg_size(&bytes).is_none()
        {
            return None;
        }

        Some(Self {
            media_type: MEDIA_TYPE,
            bytes,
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
    /// wire's: bytes a Computer could not have sent are not a picture.
    #[must_use]
    pub fn from_jpeg(bytes: Vec<u8>) -> Option<Self> {
        let (width, height) = decoded_jpeg_size(&bytes)?;

        Some(Self {
            media_type: MEDIA_TYPE,
            bytes,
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
    pub fn is_black(&self) -> bool {
        let Ok(picture) =
            image::load_from_memory_with_format(&self.bytes, image::ImageFormat::Jpeg)
        else {
            return true;
        };
        picture.to_rgb8().pixels().all(|pixel| pixel.0 == [0, 0, 0])
    }

    /// Whether every pixel is the same color.
    ///
    /// A browser can map its window before it paints anything; the first frame
    /// is then a blank white (or black) rectangle. A caller waits for a frame
    /// with content rather than handing that placeholder to a Model.
    #[must_use]
    pub fn is_blank(&self) -> bool {
        let Ok(picture) =
            image::load_from_memory_with_format(&self.bytes, image::ImageFormat::Jpeg)
        else {
            return true;
        };
        let pixels = picture.to_rgb8();
        let mut pixels = pixels.pixels();
        let Some(first) = pixels.next() else {
            return true;
        };
        pixels.all(|pixel| pixel.0 == first.0)
    }

    /// How many display pixels one picture pixel covers.
    #[must_use]
    pub fn scale(&self) -> f64 {
        f64::from(self.display_width) / f64::from(self.width.max(1))
    }

    /// Returns the display coordinate a picture coordinate names.
    #[must_use]
    pub fn to_screen(&self, x: u32, y: u32) -> (u16, u16) {
        map_to_display(
            (x, y),
            (self.width, self.height),
            (self.display_width, self.display_height),
        )
    }
}

/// Maps a picture coordinate to the display the picture was scaled from.
///
/// Each axis scales on its own, rounds to the nearest pixel, and is clamped
/// to the display's last pixel, so a Model that answers just past an edge
/// asks for the edge instead of nothing. Each picture dimension uses a
/// minimum divisor of one; a zero display dimension maps that axis to zero.
#[must_use]
pub(crate) fn map_to_display(
    point: (u32, u32),
    picture: (u32, u32),
    display: (u32, u32),
) -> (u16, u16) {
    let scale_x = f64::from(display.0) / f64::from(picture.0.max(1));
    let scale_y = f64::from(display.1) / f64::from(picture.1.max(1));
    let x = (f64::from(point.0) * scale_x).round() as u32;
    let y = (f64::from(point.1) * scale_y).round() as u32;
    (
        x.min(display.0.saturating_sub(1)) as u16,
        y.min(display.1.saturating_sub(1)) as u16,
    )
}

/// Returns the size of the bounded JPEG these bytes hold, when they decode.
///
/// The bytes are refused before the decode when they are larger than any
/// picture a Computer sends, and the decode itself is limited to [`MAX_EDGE`]
/// on each side and a bounded allocation, so a malformed or enormous image can
/// neither be huge nor take long. Only a JPEG is a picture: the media type
/// names one, and bytes another format happens to encode are not it.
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
    if width == 0 || height == 0 {
        return Err(PictureError::Encoding(
            "the screen has no pixels".to_owned(),
        ));
    }
    let frame = image::RgbImage::from_raw(width, height, rgb.to_vec()).ok_or_else(|| {
        PictureError::Encoding("the screen's pixels do not fit its size".to_owned())
    })?;
    let (target_width, target_height) = fit(width, height);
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
        if bytes.len() <= MAX_PICTURE_BYTES || quality <= 30 {
            break;
        }
        quality -= 20;
    }
    if bytes.len() > MAX_PICTURE_BYTES {
        return Err(PictureError::TooLarge {
            size: bytes.len(),
            limit: MAX_PICTURE_BYTES,
        });
    }
    Ok(Picture {
        media_type: MEDIA_TYPE,
        bytes,
        width: target_width,
        height: target_height,
        display_width: width,
        display_height: height,
    })
}

/// Decodes one workspace image and encodes it through the same bounded JPEG
/// pipeline as a screenshot.
///
/// The source bytes are already limited by the file tool. The decode has its
/// own allocation bound so a small compressed image cannot expand without
/// limit; the returned picture keeps the screenshot's edge and byte limits.
pub(crate) fn encode_image(bytes: &[u8], format: image::ImageFormat) -> Result<Picture, String> {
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
    encode_picture(rgb.as_raw(), width, height).map_err(|error| match error {
        PictureError::TooLarge { size, limit } => {
            format!("the image's picture is {size} bytes, larger than {limit}")
        }
        error => format!("the image could not be encoded: {error}"),
    })
}

/// Returns the size a display's picture has once its longest edge is capped.
#[must_use]
pub fn fit(width: u32, height: u32) -> (u32, u32) {
    let longest = width.max(height);
    if longest <= MAX_EDGE {
        return (width, height);
    }
    let scale = f64::from(MAX_EDGE) / f64::from(longest);
    (
        ((f64::from(width) * scale).round() as u32).max(1),
        ((f64::from(height) * scale).round() as u32).max(1),
    )
}

#[cfg(test)]
mod tests {
    use super::{MAX_EDGE, MAX_PICTURE_BYTES, Picture, encode_picture, fit};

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
    fn pixels_that_do_not_match_their_size_are_refused() {
        let error = encode_picture(&[0, 0, 0], 2, 2).expect_err("a short frame");
        assert!(error.to_string().contains("not 12"), "{error}");
    }

    #[test]
    fn an_all_black_frame_is_recognized() {
        let black = encode_picture(&[0; 12], 2, 2).expect("a black frame");
        assert!(black.is_black());
        assert!(black.is_blank());

        let white = encode_picture(&[255; 12], 2, 2).expect("a white frame");
        assert!(!white.is_black());
        assert!(white.is_blank());

        let painted = encode_picture(&with_red_pixel(2, 2, 1, 1), 2, 2).expect("a painted frame");
        assert!(!painted.is_black());
        assert!(!painted.is_blank());
    }

    #[test]
    fn only_a_bounded_decodable_jpeg_is_a_picture() {
        let picture = encode_picture(&with_red_pixel(2, 2, 1, 1), 2, 2).expect("a picture");
        let accepted = Picture::from_encoded(
            "image/jpeg",
            picture.bytes.clone(),
            picture.width,
            picture.height,
            picture.display_width,
            picture.display_height,
        )
        .expect("the encoded picture is one this build reads");
        assert_eq!((accepted.width, accepted.height), (2, 2));

        // A media type this build does not make is not a picture.
        assert!(
            Picture::from_encoded("image/png", picture.bytes.clone(), 2, 2, 2, 2).is_none(),
            "the media type must name a JPEG"
        );
        // The JPEG start of image is not a picture: the bytes must decode.
        assert!(
            Picture::from_encoded("image/jpeg", vec![0xff, 0xd8, 0xff, 0xd9], 2, 2, 2, 2).is_none(),
            "a prefix that does not decode is no picture"
        );
        // A declared size outside the bounds is refused before any decode.
        assert!(
            Picture::from_encoded("image/jpeg", picture.bytes.clone(), MAX_EDGE + 1, 2, 2, 2)
                .is_none(),
            "an oversized picture is refused"
        );
        assert!(
            Picture::from_encoded("image/jpeg", picture.bytes, 0, 0, 2, 2).is_none(),
            "a picture with no pixels is refused"
        );
    }

    #[test]
    fn the_largest_picture_this_computer_makes_decodes() {
        let (width, height) = (MAX_EDGE, MAX_EDGE / 2);
        let picture = encode_picture(&with_red_pixel(width, height, 10, 10), width, height)
            .expect("a picture");
        assert!(
            Picture::from_encoded(
                "image/jpeg",
                picture.bytes,
                picture.width,
                picture.height,
                picture.display_width,
                picture.display_height,
            )
            .is_some(),
            "a picture at the bounds must decode within the decode limits"
        );
    }

    #[test]
    fn a_recorded_picture_decodes_to_its_own_size() {
        let picture = encode_picture(&with_red_pixel(3, 2, 1, 1), 3, 2).expect("a picture");
        let recorded =
            Picture::from_jpeg(picture.bytes.clone()).expect("the record's JPEG decodes");
        assert_eq!((recorded.width, recorded.height), (3, 2));
        assert_eq!(recorded.bytes, picture.bytes);
        assert!(
            Picture::from_jpeg(vec![0xff, 0xd8, 0xff, 0xd9]).is_none(),
            "recorded bytes that do not decode are no picture"
        );
    }
}
