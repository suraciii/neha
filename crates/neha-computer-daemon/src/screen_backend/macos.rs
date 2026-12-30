//! Read the primary display through ScreenCaptureKit. Only preflight TCC: the
//! owner grants access in System Settings, never from a background probe.

// FFI: macOS CoreGraphics, CoreFoundation, and Accessibility framework APIs.
#![allow(unsafe_code)]

use core_foundation::{
    base::{CFType, TCFType},
    boolean::CFBoolean,
    dictionary::{CFDictionary, CFDictionaryRef},
    number::CFNumber,
    string::CFString,
};
use screencapturekit::{
    prelude::*,
    screenshot_manager::{CGImageExt, SCScreenshotManager},
    shareable_content::SCShareableContentInfo,
};
use std::io;

mod input;
pub(super) use input::{accessibility_permission, control_available, inject};

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGMainDisplayID() -> u32;
    fn CGSessionCopyCurrentDictionary() -> CFDictionaryRef;
}

pub(super) fn permission() -> &'static str {
    // This query has no arguments or ownership requirements and never prompts.
    if unsafe { CGPreflightScreenCaptureAccess() } {
        "granted"
    } else {
        "denied"
    }
}

fn check_session() -> io::Result<()> {
    if permission() != "granted" {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "screen_recording: denied",
        ));
    }
    // The Copy rule transfers one reference to this dictionary. A background
    // session can have no dictionary, and a switched-out login is off-console.
    let raw = unsafe { CGSessionCopyCurrentDictionary() };
    if !raw.is_null() {
        let session: CFDictionary<CFString, CFType> =
            unsafe { TCFType::wrap_under_create_rule(raw) };
        let flag = |key: &str| {
            session
                .find(&CFString::new(key))
                .map(|v| v.downcast::<CFBoolean>().map(bool::from))
        };
        // The lock key is absent in an unlocked session. Reject unknown types.
        // sudo can change the effective user without changing the Aqua audit
        // session or TCC grant. Never capture a different user's desktop.
        let owner = session
            .find(&CFString::new("kCGSSessionUserIDKey"))
            .and_then(|value| value.downcast::<CFNumber>())
            .and_then(|n| n.to_i64());
        if owner == Some(i64::from(unsafe { libc::geteuid() }))
            && flag("kCGSSessionOnConsoleKey") == Some(Some(true))
            && matches!(flag("CGSSessionScreenIsLocked"), None | Some(Some(false)))
        {
            return Ok(());
        }
    }
    Err(io::Error::other("the screen is locked or unavailable"))
}

pub(super) fn capture() -> io::Result<neha_computer::picture::CapturedPicture> {
    check_session()?;
    // CGMainDisplayID takes no arguments; SCDisplay uses the same display ID.
    let main = unsafe { CGMainDisplayID() };
    let display = SCShareableContent::get()
        .map_err(io::Error::other)?
        .displays()
        .into_iter()
        .find(|display| display.display_id() == main)
        .ok_or_else(|| io::Error::other("primary display unavailable"))?;
    let filter = SCContentFilter::create()
        .with_display(&display)
        .with_excluding_windows(&[])
        .build()
        .map_err(io::Error::other)?;
    // Use the same backing-pixel dimensions as input's Retina coordinate map.
    // Displays without a usable Quartz mapping can still be viewed.
    let (width, height) = input::capture_dimensions(main)
        .or_else(|| SCShareableContentInfo::for_filter(&filter).map(|info| info.pixel_size()))
        .ok_or_else(|| io::Error::other("display dimensions unavailable"))?;
    let config = SCStreamConfiguration::new()
        .with_width(width)
        .with_height(height);
    let image = SCScreenshotManager::capture_image(&filter, &config).map_err(io::Error::other)?;
    check_session()?;
    let (width, height) = (image.width() as u32, image.height() as u32);
    let rgba = image.rgba_data().map_err(io::Error::other)?;
    let mut rgb = Vec::with_capacity(width as usize * height as usize * 3);
    for pixel in rgba.chunks_exact(4) {
        rgb.extend_from_slice(&[pixel[0], pixel[1], pixel[2]]);
    }
    neha_computer::picture::encode_captured(rgb, width, height).map_err(io::Error::other)
}
