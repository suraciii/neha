//! Native desktop Point-and-Chat picker for Neha Desktop.
//!
//! Exposes a persistent line-delimited JSON protocol over stdin/stdout so the
//! Electron desktop shell can highlight semantic UI / Chromium DOM blocks at
//! interactive frame rates without spawning a process per pointer event.
//!
//! All snapping, hierarchy stepping, password redaction, cropping, and framing
//! rules live here in pure platform-independent Rust so they are tested on
//! every OS; only the OS Accessibility / screen-capture leaf adapters live in
//! `macos.rs` and `windows.rs`.

use std::io::{self, BufRead, Write};

use base64::Engine as _;
use image::ImageEncoder as _;
use serde::{Deserialize, Serialize};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod unsupported;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
use unsupported as platform;
#[cfg(target_os = "windows")]
use windows as platform;

/// Maximum bytes read for a single JSONL request line from the desktop shell.
const MAX_REQUEST_LINE_BYTES: usize = 64 * 1024;
/// Maximum Unicode scalar values preserved in a snapped element's text preview.
pub const MAX_TEXT_PREVIEW_CHARS: usize = 4_000;
/// Maximum Unicode scalar values preserved in a snapped element's short label.
const MAX_LABEL_CHARS: usize = 160;
/// Maximum Unicode scalar values preserved in a URL field.
const MAX_URL_CHARS: usize = 1_024;
/// Maximum longest edge (pixels) of a captured context image.
pub const MAX_CAPTURE_EDGE: u32 = 1_440;
/// Maximum encoded image payload size (bytes) before falling back to JPEG.
pub const MAX_CAPTURE_PNG_BYTES: usize = 1_500_000;
/// Hard ceiling on encoded image bytes returned to the desktop shell.
pub const MAX_CAPTURE_BYTES: usize = 2 * 1024 * 1024;
/// Maximum ancestor depth walked during a single hit test.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) const MAX_ANCESTOR_DEPTH: usize = 24;

/// A screen-space rectangle in the platform's native desktop coordinate system
/// (logical Quartz points on macOS; Per-Monitor DPI v2 physical pixels on Windows).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    /// Returns whether every coordinate is finite and the rectangle has positive size.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && self.width.is_finite()
            && self.height.is_finite()
            && (self.x + self.width).is_finite()
            && (self.y + self.height).is_finite()
            && self.width >= 1.0
            && self.height >= 1.0
    }

    /// Area in square coordinate units, or `0.0` for invalid rectangles.
    #[must_use]
    pub fn area(&self) -> f64 {
        if self.is_valid() {
            self.width * self.height
        } else {
            0.0
        }
    }

    /// Center point of the rectangle.
    #[must_use]
    pub fn center(&self) -> (f64, f64) {
        (self.x + self.width * 0.5, self.y + self.height * 0.5)
    }

    /// Whether `(px, py)` lies inside or on the boundary of this rectangle.
    #[must_use]
    pub fn contains(&self, px: f64, py: f64) -> bool {
        self.is_valid()
            && px >= self.x
            && py >= self.y
            && px <= self.x + self.width
            && py <= self.y + self.height
    }

    /// Whether two rectangles match within `tolerance` on every edge.
    #[must_use]
    pub fn nearly_equal(&self, other: &Self, tolerance: f64) -> bool {
        (self.x - other.x).abs() <= tolerance
            && (self.y - other.y).abs() <= tolerance
            && (self.width - other.width).abs() <= tolerance
            && (self.height - other.height).abs() <= tolerance
    }

    /// Intersects this rectangle with `bounds`, returning `None` if empty.
    #[must_use]
    pub fn clamp_to(&self, bounds: &Self) -> Option<Self> {
        if !self.is_valid() || !bounds.is_valid() {
            return None;
        }
        let left = self.x.max(bounds.x);
        let top = self.y.max(bounds.y);
        let right = (self.x + self.width).min(bounds.x + bounds.width);
        let bottom = (self.y + self.height).min(bounds.y + bounds.height);
        let width = right - left;
        let height = bottom - top;
        if width < 1.0 || height < 1.0 {
            return None;
        }
        Some(Self {
            x: left,
            y: top,
            width,
            height,
        })
    }
}

/// Prompt-free OS permission status reported to the desktop shell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionsStatus {
    pub supported: bool,
    pub accessibility: bool,
    pub screen_recording: bool,
}

/// One element along the OS Accessibility ancestor chain from leaf to window.
#[derive(Clone, Debug, PartialEq)]
pub struct RawElement {
    pub role: String,
    pub subrole: Option<String>,
    pub title: Option<String>,
    pub value: Option<String>,
    pub description: Option<String>,
    pub url: Option<String>,
    pub bounds: Rect,
    pub is_password: bool,
}

/// Raw hit-test observation returned by a platform Accessibility adapter.
#[derive(Clone, Debug, PartialEq)]
pub struct HitChain {
    pub pid: u32,
    pub app_name: String,
    pub window_title: String,
    pub window_bounds: Option<Rect>,
    /// Elements ordered leaf-first toward enclosing ancestors.
    pub elements: Vec<RawElement>,
}

/// A snapped, privacy-checked highlight target returned to the desktop overlay.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HitTarget {
    pub pid: u32,
    pub app_name: String,
    pub window_title: String,
    pub role: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub text_preview: String,
    pub bounds: Rect,
    pub is_password: bool,
    /// True when `level == 0` landed on a coarse page/window container covering
    /// most of its window; the shell applies a DIP size floor so small utility
    /// windows still highlight while giant fallback frames stay quiet for drag-crop.
    #[serde(default)]
    pub coarse: bool,
    pub level: usize,
    pub max_level: usize,
}

/// A cropped, bounded screenshot returned for one Point-and-Chat chip.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapturedRegion {
    pub media_type: String,
    pub width: u32,
    pub height: u32,
    pub base64: String,
}

/// One incoming request frame from the desktop shell.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum PickerRequest {
    Permissions,
    HitTest {
        x: f64,
        y: f64,
        #[serde(default)]
        exclude_pids: Vec<u32>,
        #[serde(default)]
        level: usize,
    },
    CaptureRegion {
        bounds: Rect,
        #[serde(default)]
        exclude_pids: Vec<u32>,
    },
    Shutdown,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
struct RequestEnvelope {
    id: u64,
    #[serde(flatten)]
    request: PickerRequest,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
struct ResponseEnvelope {
    id: u64,
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

/// Platform adapter contract implemented by `macos`, `windows`, and `unsupported`.
pub trait PickerBackend {
    fn permissions(&mut self) -> PermissionsStatus;
    fn hit_test(&mut self, x: f64, y: f64, exclude_pids: &[u32]) -> io::Result<Option<HitChain>>;
    fn capture_region(&mut self, bounds: Rect, exclude_pids: &[u32]) -> io::Result<CapturedRegion>;
}

/// Runs the native Point-and-Chat stdio JSONL helper until EOF or `shutdown`.
pub fn run_stdio() -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut backend = platform::NativePicker::new();
    run_stdio_loop_with(stdin.lock(), stdout.lock(), &mut backend)
}

/// Runs the JSONL request loop against any reader, writer, and backend.
pub fn run_stdio_loop_with<R: BufRead, W: Write, B: PickerBackend>(
    mut reader: R,
    mut writer: W,
    backend: &mut B,
) -> io::Result<()> {
    let mut raw = Vec::with_capacity(512);
    loop {
        raw.clear();
        let read = read_bounded_line(&mut reader, &mut raw, MAX_REQUEST_LINE_BYTES)?;
        if read == 0 {
            break;
        }
        if read > MAX_REQUEST_LINE_BYTES {
            write_response(
                &mut writer,
                &ResponseEnvelope {
                    id: 0,
                    ok: false,
                    result: None,
                    error: Some("request line exceeds size limit".into()),
                },
            )?;
            continue;
        }
        let line = match std::str::from_utf8(&raw) {
            Ok(text) => text.trim(),
            Err(_) => {
                write_response(
                    &mut writer,
                    &ResponseEnvelope {
                        id: 0,
                        ok: false,
                        result: None,
                        error: Some("invalid UTF-8 request".into()),
                    },
                )?;
                continue;
            }
        };
        if line.is_empty() {
            continue;
        }
        let envelope: RequestEnvelope = match serde_json::from_str(line) {
            Ok(parsed) => parsed,
            Err(error) => {
                write_response(
                    &mut writer,
                    &ResponseEnvelope {
                        id: 0,
                        ok: false,
                        result: None,
                        error: Some(format!("invalid request: {error}")),
                    },
                )?;
                continue;
            }
        };
        let (response, stop) = handle_request(envelope, backend);
        write_response(&mut writer, &response)?;
        if stop {
            break;
        }
    }
    Ok(())
}

fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    limit: usize,
) -> io::Result<usize> {
    let mut total = 0;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok(total);
        }
        if let Some(newline) = available.iter().position(|&b| b == b'\n') {
            let chunk = &available[..=newline];
            let keep = limit.saturating_sub(buf.len()).min(chunk.len());
            buf.extend_from_slice(&chunk[..keep]);
            let consumed = chunk.len();
            reader.consume(consumed);
            total = total.saturating_add(consumed);
            return Ok(total);
        }
        let keep = limit.saturating_sub(buf.len()).min(available.len());
        buf.extend_from_slice(&available[..keep]);
        let consumed = available.len();
        reader.consume(consumed);
        total = total.saturating_add(consumed);
    }
}

fn write_response<W: Write>(writer: &mut W, response: &ResponseEnvelope) -> io::Result<()> {
    serde_json::to_writer(&mut *writer, response).map_err(io::Error::other)?;
    writer.write_all(b"\n")?;
    writer.flush()
}

fn handle_request<B: PickerBackend>(
    envelope: RequestEnvelope,
    backend: &mut B,
) -> (ResponseEnvelope, bool) {
    let id = envelope.id;
    match envelope.request {
        PickerRequest::Permissions => {
            let status = backend.permissions();
            (
                ResponseEnvelope {
                    id,
                    ok: true,
                    result: serde_json::to_value(status).ok(),
                    error: None,
                },
                false,
            )
        }
        PickerRequest::HitTest {
            x,
            y,
            exclude_pids,
            level,
        } => {
            if !x.is_finite() || !y.is_finite() {
                return (
                    ResponseEnvelope {
                        id,
                        ok: false,
                        result: None,
                        error: Some("hit_test coordinates must be finite".into()),
                    },
                    false,
                );
            }
            match backend.hit_test(x, y, &exclude_pids) {
                Ok(Some(chain)) => {
                    let snapped = snap_hit_chain(&chain, level);
                    (
                        ResponseEnvelope {
                            id,
                            ok: true,
                            result: serde_json::to_value(snapped).ok(),
                            error: None,
                        },
                        false,
                    )
                }
                Ok(None) => (
                    ResponseEnvelope {
                        id,
                        ok: true,
                        result: Some(serde_json::Value::Null),
                        error: None,
                    },
                    false,
                ),
                Err(error) => (
                    ResponseEnvelope {
                        id,
                        ok: false,
                        result: None,
                        error: Some(error.to_string()),
                    },
                    false,
                ),
            }
        }
        PickerRequest::CaptureRegion {
            bounds,
            exclude_pids,
        } => {
            if !bounds.is_valid() {
                return (
                    ResponseEnvelope {
                        id,
                        ok: false,
                        result: None,
                        error: Some("capture_region bounds must be positive and finite".into()),
                    },
                    false,
                );
            }
            match backend.capture_region(bounds, &exclude_pids) {
                Ok(captured) => (
                    ResponseEnvelope {
                        id,
                        ok: true,
                        result: serde_json::to_value(captured).ok(),
                        error: None,
                    },
                    false,
                ),
                Err(error) => (
                    ResponseEnvelope {
                        id,
                        ok: false,
                        result: None,
                        error: Some(error.to_string()),
                    },
                    false,
                ),
            }
        }
        PickerRequest::Shutdown => (
            ResponseEnvelope {
                id,
                ok: true,
                result: Some(serde_json::json!({ "shutdown": true })),
                error: None,
            },
            true,
        ),
    }
}

/// Normalizes a platform Accessibility role string into a concise lowercase
/// token shared across macOS (`AXGroup`, `AXWebArea`) and Windows UIA
/// (`ListItem`, `Document`).
#[must_use]
pub fn normalize_role(role: &str, subrole: Option<&str>) -> String {
    let pick = |raw: &str| {
        let trimmed = raw.trim();
        let stripped = trimmed
            .strip_prefix("AX")
            .or_else(|| trimmed.strip_prefix("ax"))
            .unwrap_or(trimmed);
        stripped.to_ascii_lowercase()
    };
    if let Some(sub) = subrole {
        let normalized_sub = pick(sub);
        if matches!(
            normalized_sub.as_str(),
            "securetextfield"
                | "landmarkarticle"
                | "article"
                | "landmarkmain"
                | "landmarknavigation"
                | "landmarkcomplementary"
                | "landmarkregion"
                | "landmarkbanner"
                | "landmarkcontentinfo"
                | "landmarksearch"
                | "applicationdialog"
                | "applicationalertdialog"
                | "applicationtabpanel"
                | "code"
                | "blockquote"
                | "contentlist"
                | "definitionlist"
                | "descriptionlist"
                | "documentarticle"
                | "documentnote"
                | "documentregion"
        ) {
            return normalized_sub;
        }
    }
    pick(role)
}

fn is_password_element(element: &RawElement) -> bool {
    if element.is_password {
        return true;
    }
    let role = normalize_role(&element.role, element.subrole.as_deref());
    role.contains("securetext") || role.contains("password")
}

fn is_root_wrapper_role(role: &str) -> bool {
    matches!(role, "application" | "systemwide" | "desktop" | "unknown")
}

fn is_inline_leaf_role(role: &str) -> bool {
    matches!(role, "statictext" | "text" | "inline" | "generic")
}

/// Coarse page/window containers that stay available in the scroll-wheel ladder
/// but should never be auto-promoted into from an inline text leaf on `level == 0`.
fn is_coarse_container_role(role: &str) -> bool {
    matches!(
        role,
        "window" | "document" | "webarea" | "rootwebarea" | "scrollarea" | "pane" | "landmarkmain"
    )
}

fn is_semantic_block_role(role: &str) -> bool {
    matches!(
        role,
        "article"
            | "landmarkarticle"
            | "documentarticle"
            | "section"
            | "region"
            | "landmarkregion"
            | "documentregion"
            | "landmarkmain"
            | "landmarknavigation"
            | "landmarkcomplementary"
            | "landmarkbanner"
            | "landmarkcontentinfo"
            | "landmarksearch"
            | "listitem"
            | "list"
            | "contentlist"
            | "row"
            | "cell"
            | "table"
            | "datagrid"
            | "dataitem"
            | "tree"
            | "treeitem"
            | "group"
            | "dialog"
            | "applicationdialog"
            | "applicationalertdialog"
            | "tabpanel"
            | "applicationtabpanel"
            | "tabgroup"
            | "toolbar"
            | "menubar"
            | "menu"
            | "form"
            | "textarea"
            | "edit"
            | "securetextfield"
            | "document"
            | "webarea"
            | "scrollarea"
            | "pane"
            | "heading"
            | "blockquote"
            | "code"
            | "figure"
            | "button"
            | "link"
            | "hyperlink"
            | "image"
            | "window"
    )
}

fn collapse_whitespace(input: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut chars = 0;
    let mut last_was_space = true;
    for ch in input.chars() {
        if ch.is_control() && ch != '\n' && ch != '\t' {
            continue;
        }
        if ch.is_whitespace() {
            if !last_was_space && chars < max_chars {
                out.push(if ch == '\n' { '\n' } else { ' ' });
                chars += 1;
                last_was_space = true;
            }
            continue;
        }
        if chars >= max_chars {
            break;
        }
        out.push(ch);
        chars += 1;
        last_was_space = false;
    }
    out.trim().to_owned()
}

fn extract_element_text(element: &RawElement) -> String {
    if is_password_element(element) {
        return String::new();
    }
    let mut parts: Vec<String> = Vec::new();
    for candidate in [&element.title, &element.value, &element.description] {
        let Some(raw) = candidate.as_deref() else {
            continue;
        };
        let cleaned = collapse_whitespace(raw, MAX_TEXT_PREVIEW_CHARS);
        if cleaned.is_empty() {
            continue;
        }
        if parts.iter().any(|existing| existing == &cleaned) {
            continue;
        }
        parts.push(cleaned);
    }
    collapse_whitespace(&parts.join("\n"), MAX_TEXT_PREVIEW_CHARS)
}

fn extract_element_label(element: &RawElement, app_name: &str, window_title: &str) -> String {
    if is_password_element(element) {
        return "Protected input".to_owned();
    }
    for candidate in [&element.title, &element.description, &element.value] {
        if let Some(raw) = candidate.as_deref() {
            let cleaned = collapse_whitespace(raw, MAX_LABEL_CHARS);
            if !cleaned.is_empty() {
                return cleaned;
            }
        }
    }
    if !window_title.is_empty() {
        return collapse_whitespace(window_title, MAX_LABEL_CHARS);
    }
    collapse_whitespace(app_name, MAX_LABEL_CHARS)
}

/// Snaps a raw Accessibility ancestor chain into a deduplicated ladder of
/// semantic highlight blocks and selects the requested hierarchy `level`.
///
/// `level == 0` lands on the most natural starting block (promoting tiny inline
/// text spans up to their enclosing semantic block/card/button/row), while
/// higher `level` values step smoothly outward toward the window so scroll-wheel
/// resizing always visits distinct, meaningful blocks.
#[must_use]
pub fn snap_hit_chain(chain: &HitChain, level: usize) -> Option<HitTarget> {
    let app_name = collapse_whitespace(&chain.app_name, MAX_LABEL_CHARS);
    let window_title = collapse_whitespace(&chain.window_title, MAX_LABEL_CHARS);
    let chain_url = chain.elements.iter().find_map(|el| {
        el.url
            .as_deref()
            .map(|u| collapse_whitespace(u, MAX_URL_CHARS))
            .filter(|u| !u.is_empty())
    });

    // If ANY element in the hit chain is a password field (whether leaf or
    // enclosing container), treat the entire snapped target as password-protected
    // so neither text nor pixels of a password field can leak via a child span.
    let chain_has_password = chain.elements.iter().any(is_password_element);
    let mut candidates: Vec<(RawElement, String, bool)> = Vec::new();
    for element in &chain.elements {
        let role = normalize_role(&element.role, element.subrole.as_deref());
        if is_root_wrapper_role(&role) {
            continue;
        }
        if !element.bounds.is_valid() || element.bounds.width < 4.0 || element.bounds.height < 4.0 {
            continue;
        }
        // Clamp candidate bounds to the owning window when known so off-screen
        // virtualized scroll content doesn't paint a highlight beyond the window.
        let mut bounded = element.clone();
        if let Some(win_bounds) = chain.window_bounds
            && let Some(clamped) = element.bounds.clamp_to(&win_bounds)
        {
            bounded.bounds = clamped;
        }
        if bounded.bounds.width < 4.0 || bounded.bounds.height < 4.0 {
            continue;
        }
        if let Some((prev, prev_role, prev_pw)) = candidates.last_mut()
            && prev.bounds.nearly_equal(&bounded.bounds, 2.0)
        {
            // Keep the richer/more semantic element when two wrappers share the
            // exact same rectangle (common in HTML/Electron div nesting).
            let prev_semantic =
                is_semantic_block_role(prev_role) && !is_inline_leaf_role(prev_role);
            let curr_semantic = is_semantic_block_role(&role) && !is_inline_leaf_role(&role);
            let prev_text_len = extract_element_text(prev).len();
            let curr_text_len = extract_element_text(&bounded).len();
            if (!prev_semantic && curr_semantic)
                || (curr_semantic == prev_semantic && curr_text_len > prev_text_len)
            {
                *prev = bounded;
                *prev_role = role;
            }
            *prev_pw = *prev_pw || chain_has_password;
            continue;
        }
        candidates.push((bounded, role, chain_has_password));
    }

    // Always append the owning window as the outermost fallback rung if valid
    // and distinct from the last candidate.
    if let Some(win_bounds) = chain.window_bounds
        && win_bounds.is_valid()
        && win_bounds.width >= 16.0
        && win_bounds.height >= 16.0
    {
        let distinct = candidates
            .last()
            .is_none_or(|(last, _, _)| !last.bounds.nearly_equal(&win_bounds, 4.0));
        if distinct {
            candidates.push((
                RawElement {
                    role: "window".into(),
                    subrole: None,
                    title: (!window_title.is_empty()).then(|| window_title.clone()),
                    value: None,
                    description: None,
                    url: chain_url.clone(),
                    bounds: win_bounds,
                    is_password: chain_has_password,
                },
                "window".into(),
                chain_has_password,
            ));
        }
    }

    if candidates.is_empty() {
        return None;
    }

    // Choose a natural landing index (`base_idx`) for `level == 0`: if the leaf
    // is a small inline text run, promote it to the closest compact semantic
    // block ancestor without ever jumping into coarse page/window containers.
    let window_area = chain
        .window_bounds
        .map(|b| b.area())
        .filter(|&a| a > 0.0)
        .unwrap_or_else(|| candidates.last().map_or(0.0, |(el, _, _)| el.bounds.area()));
    let mut base_idx = 0usize;
    if let Some((leaf, leaf_role, _)) = candidates.first() {
        let leaf_is_tiny_or_inline = is_inline_leaf_role(leaf_role)
            || (leaf.bounds.width < 24.0 && leaf.bounds.height < 24.0);
        if leaf_is_tiny_or_inline {
            for (idx, (el, role, _)) in candidates.iter().enumerate().skip(1) {
                if is_coarse_container_role(role) {
                    break;
                }
                let reasonable_size = window_area <= 0.0 || el.bounds.area() <= window_area * 0.35;
                if is_semantic_block_role(role) && reasonable_size {
                    base_idx = idx;
                    break;
                }
            }
        }
    }

    let ladder = &candidates[base_idx..];
    let max_level = ladder.len().saturating_sub(1);
    let clamped_level = level.min(max_level);
    let (selected, selected_role, selected_pw) = &ladder[clamped_level];
    let coarse = clamped_level == 0
        && is_coarse_container_role(selected_role)
        && window_area > 0.0
        && selected.bounds.area() >= window_area * 0.55;

    // If the selected container has no direct text of its own, fall back to the
    // hit leaf's text (unless password-protected!).
    let mut text_preview = if *selected_pw {
        String::new()
    } else {
        extract_element_text(selected)
    };
    if text_preview.is_empty() && !*selected_pw {
        for (el, _, is_pw) in candidates.iter().take(base_idx + clamped_level + 1) {
            if *is_pw {
                text_preview.clear();
                break;
            }
            let text = extract_element_text(el);
            if !text.is_empty() {
                text_preview = text;
                break;
            }
        }
    }

    let label = if *selected_pw {
        "Protected input".to_owned()
    } else {
        extract_element_label(selected, &app_name, &window_title)
    };

    Some(HitTarget {
        pid: chain.pid,
        app_name,
        window_title,
        role: selected_role.clone(),
        label,
        url: if *selected_pw { None } else { chain_url },
        text_preview,
        bounds: selected.bounds,
        is_password: *selected_pw,
        coarse,
        level: clamped_level,
        max_level,
    })
}

/// Crops an RGBA pixel buffer to `(crop_x, crop_y, crop_w, crop_h)`, scales
/// down proportionally when larger than [`MAX_CAPTURE_EDGE`], and encodes a
/// bounded PNG (falling back to JPEG when a large photographic region exceeds
/// [`MAX_CAPTURE_PNG_BYTES`]).
pub fn crop_rgba_to_captured_region(
    rgba: &[u8],
    img_w: u32,
    img_h: u32,
    crop_x: u32,
    crop_y: u32,
    crop_w: u32,
    crop_h: u32,
) -> io::Result<CapturedRegion> {
    let expected = (img_w as usize)
        .checked_mul(img_h as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "image dimensions overflow"))?;
    if img_w == 0 || img_h == 0 || rgba.len() != expected {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid RGBA image buffer",
        ));
    }
    if crop_x >= img_w || crop_y >= img_h || crop_w == 0 || crop_h == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "crop rectangle lies outside the captured display",
        ));
    }
    let w = crop_w.min(img_w - crop_x);
    let h = crop_h.min(img_h - crop_y);
    if w == 0 || h == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "empty crop rectangle",
        ));
    }

    let mut cropped = Vec::with_capacity(w as usize * h as usize * 4);
    let stride = img_w as usize * 4;
    let row_start = crop_x as usize * 4;
    let row_len = w as usize * 4;
    for row in crop_y as usize..(crop_y as usize + h as usize) {
        let offset = row * stride + row_start;
        cropped.extend_from_slice(&rgba[offset..offset + row_len]);
    }

    let mut buffer = image::RgbaImage::from_raw(w, h, cropped)
        .ok_or_else(|| io::Error::other("could not assemble cropped image"))?;
    let longest = w.max(h);
    if longest > MAX_CAPTURE_EDGE {
        let scale = f64::from(MAX_CAPTURE_EDGE) / f64::from(longest);
        let next_w = ((f64::from(w) * scale).round() as u32).max(1);
        let next_h = ((f64::from(h) * scale).round() as u32).max(1);
        buffer = image::imageops::resize(
            &buffer,
            next_w,
            next_h,
            image::imageops::FilterType::Triangle,
        );
    }

    let out_w = buffer.width();
    let out_h = buffer.height();
    let mut png_bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png_bytes)
        .write_image(
            buffer.as_raw(),
            out_w,
            out_h,
            image::ExtendedColorType::Rgba8,
        )
        .map_err(io::Error::other)?;

    if png_bytes.len() <= MAX_CAPTURE_PNG_BYTES {
        return Ok(CapturedRegion {
            media_type: "image/png".into(),
            width: out_w,
            height: out_h,
            base64: base64::engine::general_purpose::STANDARD.encode(&png_bytes),
        });
    }

    let rgb = image::DynamicImage::ImageRgba8(buffer).to_rgb8();
    let mut jpeg_bytes = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg_bytes, 84);
    encoder
        .encode(rgb.as_raw(), out_w, out_h, image::ExtendedColorType::Rgb8)
        .map_err(io::Error::other)?;
    if jpeg_bytes.len() > MAX_CAPTURE_BYTES {
        return Err(io::Error::other("captured region exceeds size limit"));
    }
    Ok(CapturedRegion {
        media_type: "image/jpeg".into(),
        width: out_w,
        height: out_h,
        base64: base64::engine::general_purpose::STANDARD.encode(&jpeg_bytes),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    fn raw(role: &str, bounds: Rect) -> RawElement {
        RawElement {
            role: role.into(),
            subrole: None,
            title: None,
            value: None,
            description: None,
            url: None,
            bounds,
            is_password: false,
        }
    }

    #[test]
    fn snaps_inline_text_leaf_to_enclosing_semantic_block_and_steps_up() {
        let mut span = raw("AXStaticText", rect(120.0, 210.0, 80.0, 18.0));
        span.value = Some("Error: connection refused".into());

        let mut dup_wrapper = raw("AXGroup", rect(100.0, 200.0, 420.0, 96.0));
        dup_wrapper.subrole = Some("AXDocumentArticle".into());
        dup_wrapper.title = Some("Build Log Card".into());

        // Nearly identical wrapper around the article should be deduplicated.
        let near_dup = raw("AXGroup", rect(101.0, 200.0, 419.0, 96.0));

        let mut section = raw("AXGroup", rect(80.0, 140.0, 600.0, 500.0));
        section.subrole = Some("AXLandmarkMain".into());
        section.url = Some("https://ci.example.test/runs/42".into());

        let chain = HitChain {
            pid: 4242,
            app_name: "Google Chrome".into(),
            window_title: "CI Run #42".into(),
            window_bounds: Some(rect(0.0, 0.0, 1440.0, 900.0)),
            elements: vec![span, dup_wrapper, near_dup, section],
        };

        let level0 = snap_hit_chain(&chain, 0).expect("level 0 target");
        assert_eq!(level0.role, "documentarticle");
        assert_eq!(level0.bounds, rect(100.0, 200.0, 420.0, 96.0));
        assert_eq!(level0.label, "Build Log Card");
        assert_eq!(
            level0.url.as_deref(),
            Some("https://ci.example.test/runs/42")
        );
        assert_eq!(level0.level, 0);
        assert_eq!(level0.max_level, 2); // article -> main -> window

        let level1 = snap_hit_chain(&chain, 1).expect("level 1 target");
        assert_eq!(level1.role, "landmarkmain");
        assert_eq!(level1.bounds, rect(80.0, 140.0, 600.0, 500.0));
        assert_eq!(level1.level, 1);

        // Stepping past max_level clamps cleanly to the owning window.
        let level_max = snap_hit_chain(&chain, 99).expect("clamped level");
        assert_eq!(level_max.role, "window");
        assert_eq!(level_max.bounds, rect(0.0, 0.0, 1440.0, 900.0));
        assert_eq!(level_max.level, 2);
    }

    #[test]
    fn redacts_password_fields_even_when_stepping_to_parent() {
        let mut pw = raw("AXSecureTextField", rect(200.0, 200.0, 240.0, 36.0));
        pw.value = Some("super-secret-password".into());
        pw.is_password = true;

        let mut form = raw("AXGroup", rect(160.0, 140.0, 320.0, 220.0));
        form.title = Some("Sign in".into());
        form.url = Some("https://auth.example.test/login".into());

        let chain = HitChain {
            pid: 99,
            app_name: "Chrome".into(),
            window_title: "Sign in".into(),
            window_bounds: Some(rect(0.0, 0.0, 1280.0, 800.0)),
            elements: vec![pw.clone(), form.clone()],
        };

        for level in 0..=2 {
            let target = snap_hit_chain(&chain, level).expect("target");
            assert!(target.is_password);
            assert_eq!(target.text_preview, "");
            assert_eq!(target.label, "Protected input");
            assert_eq!(target.url, None);
        }

        // Even when hit testing lands on a non-password child span inside a
        // password field, the snapped target must still redact and mark password.
        let mut inner_text = raw("AXStaticText", rect(210.0, 206.0, 120.0, 20.0));
        inner_text.value = Some("leaked-child-text".into());
        let nested_chain = HitChain {
            pid: 99,
            app_name: "Chrome".into(),
            window_title: "Sign in".into(),
            window_bounds: Some(rect(0.0, 0.0, 1280.0, 800.0)),
            elements: vec![inner_text, pw, form],
        };
        let nested_target = snap_hit_chain(&nested_chain, 0).expect("nested password target");
        assert!(nested_target.is_password);
        assert_eq!(nested_target.text_preview, "");
        assert_eq!(nested_target.label, "Protected input");
        assert_eq!(nested_target.url, None);
    }

    #[test]
    fn clamps_overflowing_virtualized_element_bounds_to_window() {
        let mut list = raw("List", rect(20.0, 100.0, 400.0, 9000.0));
        list.title = Some("Messages".into());
        let chain = HitChain {
            pid: 7,
            app_name: "Slack".into(),
            window_title: "#general".into(),
            window_bounds: Some(rect(0.0, 0.0, 1200.0, 800.0)),
            elements: vec![list],
        };
        let target = snap_hit_chain(&chain, 0).expect("clamped list");
        assert_eq!(target.bounds, rect(20.0, 100.0, 400.0, 700.0));
    }

    #[test]
    fn keeps_inline_text_tight_instead_of_auto_promoting_into_coarse_or_oversized_containers() {
        let mut text = raw("Text", rect(120.0, 210.0, 180.0, 22.0));
        text.value = Some("Question 17: Prove the inequality".into());

        // A 50% group exceeds the 35% auto-promotion cap; a Document is coarse.
        let oversized_group = raw("Group", rect(60.0, 100.0, 900.0, 600.0));
        let document = raw("Document", rect(20.0, 80.0, 1380.0, 800.0));

        let chain = HitChain {
            pid: 77,
            app_name: "Google Chrome".into(),
            window_title: "Math Exam".into(),
            window_bounds: Some(rect(0.0, 0.0, 1440.0, 900.0)),
            elements: vec![text.clone(), oversized_group, document],
        };

        let level0 = snap_hit_chain(&chain, 0).expect("level 0 stays on text");
        assert_eq!(level0.role, "text");
        assert_eq!(level0.bounds, text.bounds);
        assert!(!level0.coarse);
        // Coarse containers remain reachable via explicit wheel stepping.
        let level2 = snap_hit_chain(&chain, 2).expect("level 2 reaches document");
        assert_eq!(level2.role, "document");
        assert!(!level2.coarse);
    }

    #[test]
    fn marks_large_level0_coarse_container_fallback_without_marking_compact_elements() {
        let doc = raw("Document", rect(0.0, 60.0, 1400.0, 840.0));
        let chain = HitChain {
            pid: 88,
            app_name: "Microsoft Edge".into(),
            window_title: "Scanned Paper.pdf".into(),
            window_bounds: Some(rect(0.0, 0.0, 1440.0, 900.0)),
            elements: vec![doc],
        };

        let level0 = snap_hit_chain(&chain, 0).expect("coarse document");
        assert_eq!(level0.role, "document");
        assert!(level0.coarse);

        // Explicit step up to window (`level > 0`) is never suppressed as coarse.
        let level1 = snap_hit_chain(&chain, 1).expect("explicit window");
        assert_eq!(level1.role, "window");
        assert!(!level1.coarse);
    }

    #[test]
    fn crops_and_encodes_rgba_to_png() {
        let mut rgba = vec![0u8; 40 * 30 * 4];
        for px in rgba.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&[24, 120, 220, 255]);
        }
        let region = crop_rgba_to_captured_region(&rgba, 40, 30, 10, 5, 20, 15).expect("crop");
        assert_eq!(region.media_type, "image/png");
        assert_eq!(region.width, 20);
        assert_eq!(region.height, 15);
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(&region.base64)
            .expect("valid base64");
        let img = image::load_from_memory_with_format(&decoded, image::ImageFormat::Png)
            .expect("valid png");
        assert_eq!(img.width(), 20);
        assert_eq!(img.height(), 15);
    }

    #[test]
    fn scales_down_oversized_crop_to_max_capture_edge() {
        let rgba = vec![200u8; 2000 * 1000 * 4];
        let region = crop_rgba_to_captured_region(&rgba, 2000, 1000, 0, 0, 2000, 1000).expect("ok");
        assert_eq!(region.width, MAX_CAPTURE_EDGE);
        assert_eq!(region.height, MAX_CAPTURE_EDGE / 2);
    }

    struct FakeBackend {
        permissions: PermissionsStatus,
        chain: Option<HitChain>,
    }

    impl PickerBackend for FakeBackend {
        fn permissions(&mut self) -> PermissionsStatus {
            self.permissions
        }

        fn hit_test(
            &mut self,
            _x: f64,
            _y: f64,
            _exclude_pids: &[u32],
        ) -> io::Result<Option<HitChain>> {
            Ok(self.chain.clone())
        }

        fn capture_region(
            &mut self,
            bounds: Rect,
            _exclude_pids: &[u32],
        ) -> io::Result<CapturedRegion> {
            Ok(CapturedRegion {
                media_type: "image/png".into(),
                width: bounds.width as u32,
                height: bounds.height as u32,
                base64: "AAAA".into(),
            })
        }
    }

    #[test]
    fn stdio_loop_handles_permissions_hit_test_capture_and_shutdown() {
        let input = concat!(
            "{\"id\":1,\"cmd\":\"permissions\"}\n",
            "{\"id\":2,\"cmd\":\"hit_test\",\"x\":150,\"y\":220,\"exclude_pids\":[10],\"level\":0}\n",
            "{\"id\":3,\"cmd\":\"capture_region\",\"bounds\":{\"x\":10,\"y\":20,\"width\":100,\"height\":50}}\n",
            "{\"id\":4,\"cmd\":\"shutdown\"}\n",
            "{\"id\":5,\"cmd\":\"permissions\"}\n",
        );
        let mut el = raw("Button", rect(120.0, 200.0, 120.0, 36.0));
        el.title = Some("Deploy".into());
        let mut backend = FakeBackend {
            permissions: PermissionsStatus {
                supported: true,
                accessibility: true,
                screen_recording: true,
            },
            chain: Some(HitChain {
                pid: 55,
                app_name: "VS Code".into(),
                window_title: "main.rs".into(),
                window_bounds: Some(rect(0.0, 0.0, 1280.0, 800.0)),
                elements: vec![el],
            }),
        };
        let mut output = Vec::new();
        run_stdio_loop_with(Cursor::new(input), &mut output, &mut backend).expect("loop");
        let lines: Vec<serde_json::Value> = String::from_utf8(output)
            .expect("utf8")
            .lines()
            .map(|l| serde_json::from_str(l).expect("json"))
            .collect();
        // Loop stopped on shutdown (id 4), so id 5 was never processed.
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0]["id"], 1);
        assert_eq!(lines[0]["ok"], true);
        assert_eq!(lines[0]["result"]["supported"], true);
        assert_eq!(lines[1]["id"], 2);
        assert_eq!(lines[1]["result"]["label"], "Deploy");
        assert_eq!(lines[1]["result"]["app_name"], "VS Code");
        assert_eq!(lines[2]["id"], 3);
        assert_eq!(lines[2]["result"]["width"], 100);
        assert_eq!(lines[3]["id"], 4);
        assert_eq!(lines[3]["result"]["shutdown"], true);
    }
}
