//! macOS Accessibility + ScreenCaptureKit backend for Desktop Point-and-Chat.
//!
//! Chromium browsers (Chrome, Edge, Arc, Brave) and Electron apps (VS Code,
//! Slack, Notion, Discord) lazily build their OS accessibility tree only after
//! `AXManualAccessibility = true` is set on the owning `AXUIElement`. Setting
//! that attribute once per PID unlocks full HTML DOM block hit testing without
//! any browser extension.

// FFI: macOS ApplicationServices (AXUIElement), CoreGraphics, CoreFoundation,
// and ScreenCaptureKit framework APIs.
#![allow(unsafe_code)]

use std::{collections::HashSet, ffi::c_void, io, ptr};

use core_foundation::{
    array::CFArray,
    base::{CFType, CFTypeRef, TCFType},
    boolean::CFBoolean,
    dictionary::CFDictionary,
    number::CFNumber,
    string::{CFString, CFStringRef},
    url::CFURL,
};
use core_graphics::{
    display::CGDisplay,
    geometry::{CGPoint, CGRect, CGSize},
    window::{
        CGWindowListCopyWindowInfo, kCGNullWindowID, kCGWindowListExcludeDesktopElements,
        kCGWindowListOptionOnScreenOnly,
    },
};
use screencapturekit::{
    prelude::*,
    screenshot_manager::{CGImageExt, SCScreenshotManager},
    shareable_content::SCShareableContentInfo,
};

use super::{
    CapturedRegion, HitChain, MAX_ANCESTOR_DEPTH, PermissionsStatus, PickerBackend, RawElement,
    Rect, crop_rgba_to_captured_region,
};

const K_AX_VALUE_TYPE_CG_POINT: i32 = 1;
const K_AX_VALUE_TYPE_CG_SIZE: i32 = 2;
const MAX_CHILD_TEXT_NODES: usize = 24;
const MAX_CHILD_TEXT_DEPTH: usize = 3;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXUIElementCreateApplication(pid: libc::pid_t) -> CFTypeRef;
    fn AXUIElementCopyElementAtPosition(
        application: CFTypeRef,
        x: f32,
        y: f32,
        element: *mut CFTypeRef,
    ) -> i32;
    fn AXUIElementCopyAttributeValue(
        element: CFTypeRef,
        attribute: CFStringRef,
        value: *mut CFTypeRef,
    ) -> i32;
    fn AXUIElementSetAttributeValue(
        element: CFTypeRef,
        attribute: CFStringRef,
        value: CFTypeRef,
    ) -> i32;
    fn AXUIElementGetTypeID() -> usize;
    fn AXValueGetTypeID() -> usize;
    fn AXValueGetValue(value: CFTypeRef, value_type: i32, value_ptr: *mut c_void) -> u8;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
}

struct WindowHit {
    pid: u32,
    app_name: String,
    window_title: String,
    bounds: Rect,
}

pub(super) struct NativePicker {
    woken_pids: HashSet<u32>,
}

impl NativePicker {
    pub(super) fn new() -> Self {
        Self {
            woken_pids: HashSet::new(),
        }
    }

    fn wake_chromium_accessibility(&mut self, pid: u32, app_element: &CFType) {
        if !self.woken_pids.insert(pid) {
            return;
        }
        let manual = CFString::new("AXManualAccessibility");
        let enhanced = CFString::new("AXEnhancedUserInterface");
        let enabled = CFBoolean::true_value();
        unsafe {
            let _ = AXUIElementSetAttributeValue(
                app_element.as_CFTypeRef(),
                manual.as_concrete_TypeRef(),
                enabled.as_CFTypeRef(),
            );
            let _ = AXUIElementSetAttributeValue(
                app_element.as_CFTypeRef(),
                enhanced.as_concrete_TypeRef(),
                enabled.as_CFTypeRef(),
            );
        }
    }
}

impl PickerBackend for NativePicker {
    fn permissions(&mut self) -> PermissionsStatus {
        let accessibility = unsafe { AXIsProcessTrusted() != 0 };
        let screen_recording = unsafe { CGPreflightScreenCaptureAccess() };
        PermissionsStatus {
            supported: true,
            accessibility,
            screen_recording,
        }
    }

    fn hit_test(&mut self, x: f64, y: f64, exclude_pids: &[u32]) -> io::Result<Option<HitChain>> {
        let Some(win) = frontmost_window_at(x, y, exclude_pids) else {
            return Ok(None);
        };

        let mut elements = Vec::new();
        if unsafe { AXIsProcessTrusted() != 0 }
            && let Some(app_element) = ax_application(win.pid)
        {
            self.wake_chromium_accessibility(win.pid, &app_element);
            if let Some(hit) = ax_element_at_position(&app_element, x as f32, y as f32) {
                elements = collect_ancestor_chain(&hit);
            }
        }

        Ok(Some(HitChain {
            pid: win.pid,
            app_name: win.app_name,
            window_title: win.window_title,
            window_bounds: Some(win.bounds),
            elements,
        }))
    }

    fn capture_region(&mut self, bounds: Rect, exclude_pids: &[u32]) -> io::Result<CapturedRegion> {
        if !unsafe { CGPreflightScreenCaptureAccess() } {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "screen_recording: denied",
            ));
        }

        let content = SCShareableContent::get().map_err(io::Error::other)?;
        let (cx, cy) = bounds.center();
        let displays = content.displays();
        let display = displays
            .iter()
            .find(|d| {
                let b = CGDisplay::new(d.display_id()).bounds();
                Rect {
                    x: b.origin.x,
                    y: b.origin.y,
                    width: b.size.width,
                    height: b.size.height,
                }
                .contains(cx, cy)
            })
            .or_else(|| displays.first())
            .ok_or_else(|| io::Error::other("no display available for capture"))?;

        let display_cg = CGDisplay::new(display.display_id()).bounds();
        let display_rect = Rect {
            x: display_cg.origin.x,
            y: display_cg.origin.y,
            width: display_cg.size.width,
            height: display_cg.size.height,
        };
        let clamped = bounds
            .clamp_to(&display_rect)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "bounds outside display"))?;

        let all_windows = content.windows();
        let excluded: Vec<_> = all_windows
            .iter()
            .filter(|window| {
                window
                    .owning_application()
                    .and_then(|app| u32::try_from(app.process_id()).ok())
                    .is_some_and(|pid| exclude_pids.contains(&pid))
            })
            .collect();

        let filter = SCContentFilter::create()
            .with_display(display)
            .with_excluding_windows(&excluded)
            .build()
            .map_err(io::Error::other)?;

        let (pixel_w, pixel_h) = display_pixel_size(display.display_id())
            .or_else(|| SCShareableContentInfo::for_filter(&filter).map(|info| info.pixel_size()))
            .unwrap_or((display.width(), display.height()));
        let config = SCStreamConfiguration::new()
            .with_width(pixel_w)
            .with_height(pixel_h);
        let image =
            SCScreenshotManager::capture_image(&filter, &config).map_err(io::Error::other)?;
        let img_w = image.width() as u32;
        let img_h = image.height() as u32;
        let rgba = image.rgba_data().map_err(io::Error::other)?;

        let scale_x = f64::from(img_w) / display_rect.width.max(1.0);
        let scale_y = f64::from(img_h) / display_rect.height.max(1.0);
        let crop_x = ((clamped.x - display_rect.x) * scale_x).floor().max(0.0) as u32;
        let crop_y = ((clamped.y - display_rect.y) * scale_y).floor().max(0.0) as u32;
        let crop_w = (clamped.width * scale_x).ceil().max(1.0) as u32;
        let crop_h = (clamped.height * scale_y).ceil().max(1.0) as u32;

        crop_rgba_to_captured_region(&rgba, img_w, img_h, crop_x, crop_y, crop_w, crop_h)
    }
}

fn display_pixel_size(display_id: u32) -> Option<(u32, u32)> {
    let display = CGDisplay::new(display_id);
    let mode = display.display_mode()?;
    let bounds = display.bounds();
    let mut pixels = (
        u32::try_from(mode.pixel_width()).ok()?,
        u32::try_from(mode.pixel_height()).ok()?,
    );
    if pixels.0 == 0 || pixels.1 == 0 {
        return None;
    }
    if (pixels.0 > pixels.1) != (bounds.size.width > bounds.size.height) {
        pixels = (pixels.1, pixels.0);
    }
    Some(pixels)
}

fn frontmost_window_at(x: f64, y: f64, exclude_pids: &[u32]) -> Option<WindowHit> {
    let raw = unsafe {
        CGWindowListCopyWindowInfo(
            kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements,
            kCGNullWindowID,
        )
    };
    if raw.is_null() {
        return None;
    }
    let windows: CFArray<CFDictionary<CFString, CFType>> =
        unsafe { TCFType::wrap_under_create_rule(raw) };
    let bounds_key = CFString::new("kCGWindowBounds");
    let pid_key = CFString::new("kCGWindowOwnerPID");
    let owner_key = CFString::new("kCGWindowOwnerName");
    let name_key = CFString::new("kCGWindowName");
    let layer_key = CFString::new("kCGWindowLayer");
    let alpha_key = CFString::new("kCGWindowAlpha");
    let point = CGPoint::new(x, y);

    for window in windows.iter() {
        let layer = window
            .find(&layer_key)
            .and_then(|v| v.downcast::<CFNumber>())
            .and_then(|n| n.to_i32())
            .unwrap_or(0);
        if layer != 0 {
            continue;
        }
        let alpha = window
            .find(&alpha_key)
            .and_then(|v| v.downcast::<CFNumber>())
            .and_then(|n| n.to_f64())
            .unwrap_or(1.0);
        if alpha <= 0.01 {
            continue;
        }
        let Some(pid) = window
            .find(&pid_key)
            .and_then(|v| v.downcast::<CFNumber>())
            .and_then(|n| n.to_i32())
            .and_then(|p| u32::try_from(p).ok())
            .filter(|&p| p > 0)
        else {
            continue;
        };
        if exclude_pids.contains(&pid) {
            continue;
        }
        let Some(dict) = window
            .find(&bounds_key)
            .and_then(|v| v.downcast::<CFDictionary>())
        else {
            continue;
        };
        let Some(rect) = CGRect::from_dict_representation(&dict) else {
            continue;
        };
        if rect.size.width < 8.0 || rect.size.height < 8.0 || !rect.contains(&point) {
            continue;
        }
        let app_name = window
            .find(&owner_key)
            .and_then(|v| v.downcast::<CFString>())
            .map(|s| s.to_string())
            .unwrap_or_default();
        let window_title = window
            .find(&name_key)
            .and_then(|v| v.downcast::<CFString>())
            .map(|s| s.to_string())
            .unwrap_or_default();
        return Some(WindowHit {
            pid,
            app_name,
            window_title,
            bounds: Rect {
                x: rect.origin.x,
                y: rect.origin.y,
                width: rect.size.width,
                height: rect.size.height,
            },
        });
    }
    None
}

fn ax_application(pid: u32) -> Option<CFType> {
    let pid = libc::pid_t::try_from(pid).ok()?;
    let raw = unsafe { AXUIElementCreateApplication(pid) };
    if raw.is_null() {
        None
    } else {
        Some(unsafe { CFType::wrap_under_create_rule(raw) })
    }
}

fn ax_element_at_position(app: &CFType, x: f32, y: f32) -> Option<CFType> {
    let mut out: CFTypeRef = ptr::null();
    let status = unsafe { AXUIElementCopyElementAtPosition(app.as_CFTypeRef(), x, y, &mut out) };
    if status != 0 || out.is_null() {
        return None;
    }
    let elem = unsafe { CFType::wrap_under_create_rule(out) };
    if elem.type_of() != unsafe { AXUIElementGetTypeID() } {
        return None;
    }
    Some(elem)
}

fn ax_attr(element: &CFType, name: &str) -> Option<CFType> {
    let attr = CFString::new(name);
    let mut out: CFTypeRef = ptr::null();
    let status = unsafe {
        AXUIElementCopyAttributeValue(element.as_CFTypeRef(), attr.as_concrete_TypeRef(), &mut out)
    };
    if status != 0 || out.is_null() {
        return None;
    }
    Some(unsafe { CFType::wrap_under_create_rule(out) })
}

fn ax_string(element: &CFType, name: &str) -> Option<String> {
    let val = ax_attr(element, name)?;
    if let Some(s) = val.downcast::<CFString>() {
        let text = s.to_string();
        if !text.trim().is_empty() {
            return Some(text);
        }
    }
    if let Some(u) = val.downcast::<CFURL>() {
        let text = u.get_string().to_string();
        if !text.trim().is_empty() {
            return Some(text);
        }
    }
    None
}

fn ax_bounds(element: &CFType) -> Option<Rect> {
    let pos_val = ax_attr(element, "AXPosition")?;
    let size_val = ax_attr(element, "AXSize")?;
    let ax_value_type = unsafe { AXValueGetTypeID() };
    if pos_val.type_of() != ax_value_type || size_val.type_of() != ax_value_type {
        return None;
    }
    let mut pt = CGPoint::new(0.0, 0.0);
    let mut sz = CGSize::new(0.0, 0.0);
    let ok_pt = unsafe {
        AXValueGetValue(
            pos_val.as_CFTypeRef(),
            K_AX_VALUE_TYPE_CG_POINT,
            (&raw mut pt).cast(),
        ) != 0
    };
    let ok_sz = unsafe {
        AXValueGetValue(
            size_val.as_CFTypeRef(),
            K_AX_VALUE_TYPE_CG_SIZE,
            (&raw mut sz).cast(),
        ) != 0
    };
    if !ok_pt || !ok_sz {
        return None;
    }
    let rect = Rect {
        x: pt.x,
        y: pt.y,
        width: sz.width,
        height: sz.height,
    };
    rect.is_valid().then_some(rect)
}

fn collect_descendant_text(
    element: &CFType,
    depth: usize,
    budget: &mut usize,
    out: &mut Vec<String>,
) {
    if depth == 0 || *budget == 0 {
        return;
    }
    let role = ax_string(element, "AXRole").unwrap_or_default();
    let subrole = ax_string(element, "AXSubrole");
    if role.eq_ignore_ascii_case("AXSecureTextField")
        || subrole
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("AXSecureTextField"))
    {
        return;
    }
    for attr in ["AXValue", "AXTitle", "AXDescription"] {
        if let Some(text) = ax_string(element, attr) {
            let trimmed = text.trim();
            if !trimmed.is_empty() && !out.iter().any(|existing| existing == trimmed) {
                out.push(trimmed.to_owned());
                break;
            }
        }
    }
    let Some(children_val) = ax_attr(element, "AXChildren") else {
        return;
    };
    // `ConcreteCFType` is only implemented for untyped `CFArray` (`CFArray<*const c_void>`).
    let Some(children) = children_val.downcast::<CFArray>() else {
        return;
    };
    let elem_type = unsafe { AXUIElementGetTypeID() };
    for raw_child in children.iter() {
        if *budget == 0 {
            break;
        }
        let child_ptr = *raw_child;
        if child_ptr.is_null() {
            continue;
        }
        let child = unsafe { CFType::wrap_under_get_rule(child_ptr) };
        if child.type_of() != elem_type {
            continue;
        }
        *budget -= 1;
        collect_descendant_text(&child, depth - 1, budget, out);
    }
}

fn read_raw_element(element: &CFType, collect_children_text: bool) -> Option<RawElement> {
    let role = ax_string(element, "AXRole").unwrap_or_else(|| "unknown".into());
    let subrole = ax_string(element, "AXSubrole");
    let is_password = role.eq_ignore_ascii_case("AXSecureTextField")
        || subrole
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("AXSecureTextField"));
    let bounds = ax_bounds(element)?;

    let (title, mut value, description, url) = if is_password {
        (None, None, None, None)
    } else {
        (
            ax_string(element, "AXTitle"),
            ax_string(element, "AXValue"),
            ax_string(element, "AXDescription"),
            ax_string(element, "AXURL").or_else(|| ax_string(element, "AXDocument")),
        )
    };

    if !is_password && collect_children_text && value.is_none() && title.is_none() {
        let mut snippets = Vec::new();
        let mut budget = MAX_CHILD_TEXT_NODES;
        collect_descendant_text(element, MAX_CHILD_TEXT_DEPTH, &mut budget, &mut snippets);
        if !snippets.is_empty() {
            value = Some(snippets.join(" "));
        }
    }

    Some(RawElement {
        role,
        subrole,
        title,
        value,
        description,
        url,
        bounds,
        is_password,
    })
}

fn collect_ancestor_chain(leaf: &CFType) -> Vec<RawElement> {
    let mut elements = Vec::new();
    let mut current = Some(leaf.clone());
    let elem_type = unsafe { AXUIElementGetTypeID() };

    for depth in 0..MAX_ANCESTOR_DEPTH {
        let Some(node) = current else {
            break;
        };
        if let Some(raw) = read_raw_element(&node, depth <= 3) {
            elements.push(raw);
        }
        current = ax_attr(&node, "AXParent").filter(|parent| parent.type_of() == elem_type);
    }
    elements
}
