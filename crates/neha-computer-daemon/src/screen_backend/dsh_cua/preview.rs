//! Screenshot validation, bounded PNG/JPEG decoding, and best-effort UI
//! preview capture for DSH CUA observations and actions.

use base64::Engine as _;
use neha::computer::WindowPreview;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};

use super::agent::{BotAppState, Bounds};
use super::connection::SharedConnection;
use super::observe::{app_name, latest_observed_window, parse_bounds};
use super::protocol::{MAX_SCREENSHOT_PNG_BYTES, NativeError};

/// Largest PNG dimension accepted from a single-window capture.
const MAX_PNG_EDGE: u32 = 16_384;

/// The preview-only screenshot budget. This is passed directly to the shared
/// connection request; it never changes the helper's global screenshot timeout.
const PREVIEW_TIMEOUT_MS: u64 = 800;

pub(super) fn format_dimension(value: f64) -> String {
    if (value - value.round()).abs() < f64::EPSILON {
        format!("{}", value.round() as i64)
    } else {
        format!("{value:.1}")
    }
}

pub(super) struct DecodedScreenshot {
    pub picture: neha_computer::picture::Picture,
    pub preview: Option<neha_computer::picture::Picture>,
    pub bounds_width: f64,
    pub bounds_height: f64,
}

/// One validated screenshot answer whose pixels are still encoded.
struct ScreenshotAnswer {
    data: String,
    pixel_width: u32,
    pixel_height: u32,
    bounds: Bounds,
}

fn validate_screenshot(
    value: &Value,
    expected_window: &str,
) -> Result<ScreenshotAnswer, NativeError> {
    let Some(object) = value.as_object() else {
        return Err(NativeError::refused(
            "NATIVE_PROTOCOL",
            "the native screenshot answer is not an object",
        ));
    };
    if object.get("windowId").and_then(Value::as_str) != Some(expected_window) {
        return Err(NativeError::refused(
            "NATIVE_PROTOCOL",
            "the native screenshot belongs to another window",
        ));
    }
    if object.get("mimeType").and_then(Value::as_str) != Some("image/png") {
        return Err(NativeError::refused(
            "NATIVE_PROTOCOL",
            "the native screenshot is not a PNG",
        ));
    }
    let pixel_width = object
        .get("pixelWidth")
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .filter(|width| (1..=MAX_PNG_EDGE).contains(width))
        .ok_or_else(|| {
            NativeError::refused(
                "NATIVE_PROTOCOL",
                "the native screenshot has an invalid width",
            )
        })?;
    let pixel_height = object
        .get("pixelHeight")
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .filter(|height| (1..=MAX_PNG_EDGE).contains(height))
        .ok_or_else(|| {
            NativeError::refused(
                "NATIVE_PROTOCOL",
                "the native screenshot has an invalid height",
            )
        })?;
    let Some(bounds) = object.get("bounds").and_then(parse_bounds) else {
        return Err(NativeError::refused(
            "NATIVE_PROTOCOL",
            "the native screenshot carries invalid window bounds",
        ));
    };
    let Some(data) = object.get("data").and_then(Value::as_str) else {
        return Err(NativeError::refused(
            "NATIVE_PROTOCOL",
            "the native screenshot carries no image data",
        ));
    };
    Ok(ScreenshotAnswer {
        data: data.to_owned(),
        pixel_width,
        pixel_height,
        bounds,
    })
}

/// Captures one preview without allowing a failure to change the action's
/// result. A fatal request failure is reported so the agent drops the shared
/// connection; its late reply then cannot enter a later request's stream.
pub(super) async fn capture_preview<S>(
    connection: &SharedConnection<S>,
    state: &mut BotAppState,
    app_ref: &str,
    app_handle: &str,
    window: Option<&str>,
    force: bool,
) -> (Option<WindowPreview>, bool)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let owned_window = match window {
        Some(window) => Some(window.to_owned()),
        None => {
            let mut known: Vec<String> = state
                .windows
                .iter()
                .filter(|(_, owner)| owner.as_str() == app_ref)
                .map(|(window, _)| window.clone())
                .collect();
            known.sort();
            if let Some(window) =
                latest_observed_window(state, app_ref).or_else(|| known.first().cloned())
            {
                Some(window)
            } else {
                // Never issue an unbounded window-list request from the
                // preview path: the action must stay inside the preview
                // budget, so an unknown window simply has no preview.
                return (None, false);
            }
        }
    };
    let Some(window) = owned_window else {
        return (None, false);
    };
    let now = std::time::Instant::now();
    if force {
        state.record_preview_attempt(&window, now);
    } else if !state.begin_preview(&window, now) {
        return (None, false);
    }
    let result = connection
        .request_best_effort(
            "screenshot",
            json!({"appHandle": app_handle, "windowId": window}),
            PREVIEW_TIMEOUT_MS,
        )
        .await;
    match result {
        Ok(value) => match decode_preview_only(&value, &window).await {
            Ok(picture) => (
                Some(WindowPreview {
                    window_title: state.window_titles.get(&window).cloned().flatten(),
                    app_name: app_name(state, app_ref),
                    window_id: window,
                    picture: neha_computer::picture::wire_picture(&picture),
                }),
                false,
            ),
            Err(error) => {
                tracing::debug!(
                    target: "neha::computer::dsh_cua",
                    app_ref,
                    window_id = %window,
                    code = %error.code,
                    error = %error.message,
                    "preview screenshot decode failed"
                );
                (None, false)
            }
        },
        Err(error) => (None, error.fatal),
    }
}

/// Decodes a validated PNG screenshot into raw RGB bytes after checking bounds.
fn decode_png_rgb(
    data: &str,
    pixel_width: u32,
    pixel_height: u32,
) -> Result<image::RgbImage, NativeError> {
    let max_base64 = MAX_SCREENSHOT_PNG_BYTES.div_ceil(3) * 4;
    if data.len() > max_base64 {
        return Err(NativeError::refused(
            "NATIVE_RESPONSE_LIMIT",
            "the native screenshot exceeded its size limit",
        ));
    }
    let png = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|_| {
            NativeError::refused(
                "NATIVE_PROTOCOL",
                "the native screenshot is not valid base64",
            )
        })?;
    if png.len() > MAX_SCREENSHOT_PNG_BYTES {
        return Err(NativeError::refused(
            "NATIVE_RESPONSE_LIMIT",
            "the native screenshot exceeded its size limit",
        ));
    }
    let mut reader =
        image::ImageReader::with_format(std::io::Cursor::new(&png), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_PNG_EDGE);
    limits.max_image_height = Some(MAX_PNG_EDGE);
    limits.max_alloc = Some(512 * 1024 * 1024);
    reader.limits(limits);
    let decoded = reader.decode().map_err(|_| {
        NativeError::refused(
            "NATIVE_PROTOCOL",
            "the native screenshot could not be decoded",
        )
    })?;
    if decoded.width() != pixel_width || decoded.height() != pixel_height {
        return Err(NativeError::refused(
            "NATIVE_PROTOCOL",
            "the native screenshot dimensions disagree with its pixels",
        ));
    }
    Ok(decoded.to_rgb8())
}

/// Decodes a native screenshot directly into a bounded UI preview JPEG without
/// cloning pixels or encoding a throwaway Model image.
fn decode_preview_png(
    data: &str,
    pixel_width: u32,
    pixel_height: u32,
) -> Result<neha_computer::picture::Picture, NativeError> {
    let rgb = decode_png_rgb(data, pixel_width, pixel_height)?;
    neha_computer::picture::encode_preview_picture_owned(rgb.into_raw(), pixel_width, pixel_height)
        .map_err(|error| {
            NativeError::refused(
                "SCREENSHOT_IMAGE_FAILED",
                format!("the native preview could not be encoded: {error}"),
            )
        })
}

async fn decode_preview_only(
    value: &Value,
    expected_window: &str,
) -> Result<neha_computer::picture::Picture, NativeError> {
    let ScreenshotAnswer {
        data,
        pixel_width,
        pixel_height,
        ..
    } = validate_screenshot(value, expected_window)?;
    tokio::task::spawn_blocking(move || decode_preview_png(&data, pixel_width, pixel_height))
        .await
        .map_err(|error| {
            NativeError::refused(
                "SCREENSHOT_IMAGE_FAILED",
                format!("the native preview decoder did not finish: {error}"),
            )
        })?
}

/// Decodes the native screenshot's PNG bytes and encodes the bounded picture.
///
/// Runs on the blocking pool: decoding a screenshot and encoding a JPEG are
/// CPU-bound and must not hold a Tokio worker.
fn decode_screenshot_png(
    data: &str,
    pixel_width: u32,
    pixel_height: u32,
    include_preview: bool,
) -> Result<
    (
        neha_computer::picture::Picture,
        Option<neha_computer::picture::Picture>,
    ),
    NativeError,
> {
    let rgb = decode_png_rgb(data, pixel_width, pixel_height)?;
    let encode_model = |rgb: image::RgbImage| {
        neha_computer::picture::encode_picture_owned(rgb.into_raw(), pixel_width, pixel_height)
            .map_err(|error| {
                NativeError::refused(
                    "SCREENSHOT_IMAGE_FAILED",
                    format!("the native screenshot could not be encoded: {error}"),
                )
            })
    };
    if include_preview {
        let picture = encode_model(rgb.clone())?;
        // Preview encoding is best-effort: a preview codec failure must never
        // discard the Model picture that already succeeded.
        let preview = match neha_computer::picture::encode_preview_picture_owned(
            rgb.into_raw(),
            pixel_width,
            pixel_height,
        ) {
            Ok(picture) => Some(picture),
            Err(error) => {
                tracing::debug!(
                    target: "neha::computer::dsh_cua",
                    error = %error,
                    "preview screenshot encode failed"
                );
                None
            }
        };
        Ok((picture, preview))
    } else {
        Ok((encode_model(rgb)?, None))
    }
}

pub(super) async fn decode_screenshot(
    value: &Value,
    expected_window: &str,
    include_preview: bool,
) -> Result<DecodedScreenshot, NativeError> {
    let ScreenshotAnswer {
        data,
        pixel_width,
        pixel_height,
        bounds,
    } = validate_screenshot(value, expected_window)?;
    let picture = tokio::task::spawn_blocking(move || {
        decode_screenshot_png(&data, pixel_width, pixel_height, include_preview)
    })
    .await
    .map_err(|error| {
        NativeError::refused(
            "SCREENSHOT_IMAGE_FAILED",
            format!("the native screenshot decoder did not finish: {error}"),
        )
    })??;
    Ok(DecodedScreenshot {
        picture: picture.0,
        preview: picture.1,
        bounds_width: bounds.width,
        bounds_height: bounds.height,
    })
}
