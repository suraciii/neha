//! Windows UI Automation + GDI capture backend for Desktop Point-and-Chat.
//!
//! Chromium browsers (Chrome, Edge, Arc, Brave) and Electron apps (VS Code,
//! Slack, Notion, Discord) expose their live DOM blocks natively through
//! Windows UI Automation (`IUIAutomation::ElementFromPoint`). Running under
//! Per-Monitor DPI Awareness v2 keeps UIA rectangles and GDI pixel captures
//! aligned across mixed-DPI multi-monitor setups.

// FFI: Win32 UI Automation (COM), GDI, DPI awareness, and process-query APIs.
#![allow(unsafe_code)]

use std::{
    ffi::OsString,
    io,
    mem::size_of,
    os::windows::ffi::OsStringExt,
    path::Path,
    ptr::null_mut,
    time::{Duration, Instant},
};

use scopeguard::guard;
use windows::{
    Win32::{
        Foundation::{HWND as WIN_HWND, POINT},
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize,
        },
        UI::Accessibility::{
            CUIAutomation, CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationElement,
            IUIAutomationTextPattern, IUIAutomationTreeWalker, IUIAutomationValuePattern,
            UIA_AppBarControlTypeId, UIA_ButtonControlTypeId, UIA_CONTROLTYPE_ID,
            UIA_CheckBoxControlTypeId, UIA_ComboBoxControlTypeId, UIA_CustomControlTypeId,
            UIA_DataGridControlTypeId, UIA_DataItemControlTypeId, UIA_DocumentControlTypeId,
            UIA_EditControlTypeId, UIA_GroupControlTypeId, UIA_HeaderControlTypeId,
            UIA_HeaderItemControlTypeId, UIA_HyperlinkControlTypeId, UIA_ImageControlTypeId,
            UIA_ListControlTypeId, UIA_ListItemControlTypeId, UIA_MenuBarControlTypeId,
            UIA_MenuControlTypeId, UIA_MenuItemControlTypeId, UIA_PaneControlTypeId,
            UIA_RadioButtonControlTypeId, UIA_StatusBarControlTypeId, UIA_TabControlTypeId,
            UIA_TabItemControlTypeId, UIA_TableControlTypeId, UIA_TextControlTypeId,
            UIA_TextPatternId, UIA_TitleBarControlTypeId, UIA_ToolBarControlTypeId,
            UIA_TreeControlTypeId, UIA_TreeItemControlTypeId, UIA_ValuePatternId,
            UIA_WindowControlTypeId,
        },
    },
    core::Interface as _,
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HWND as SYS_HWND, LPARAM, RECT as SYS_RECT},
    Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleDC,
        CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, GetDC, ReleaseDC,
        SRCCOPY, SelectObject,
    },
    System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    },
    UI::{
        HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext},
        WindowsAndMessaging::{
            EnumChildWindows, EnumWindows, GA_ROOT, GetAncestor, GetClassNameW, GetSystemMetrics,
            GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
            SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
            SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_NULL,
        },
    },
};

use super::{
    CapturedRegion, HitChain, MAX_ANCESTOR_DEPTH, MAX_TEXT_PREVIEW_CHARS, PermissionsStatus,
    PickerBackend, RawElement, Rect, crop_rgba_to_captured_region,
};

const UIA_CONNECTION_TIMEOUT_MS: u32 = 150;
const UIA_TRANSACTION_TIMEOUT_MS: u32 = 250;
const HWND_PING_TIMEOUT_MS: u32 = 50;
const MAX_DESCENT_DEPTH: usize = 64;
const MAX_SIBLINGS_PER_LEVEL: usize = 512;
const MAX_BRANCHES_PER_LEVEL: usize = 3;
const MAX_VISITED_NODES: usize = 600;
const MAX_DESCENT_DURATION: Duration = Duration::from_millis(90);
const MAX_MATERIALIZED_ELEMENTS: usize = 32;
const MAX_TEXT_PATTERN_LEAF_DEPTH: usize = 3;

fn create_uia_client() -> Option<IUIAutomation> {
    let automation: IUIAutomation = unsafe {
        CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
            .or_else(|_| CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER))
            .ok()?
    };
    if let Ok(a2) = automation.cast::<IUIAutomation2>() {
        unsafe {
            let _ = a2.SetConnectionTimeout(UIA_CONNECTION_TIMEOUT_MS);
            let _ = a2.SetTransactionTimeout(UIA_TRANSACTION_TIMEOUT_MS);
        }
    }
    Some(automation)
}

pub(super) struct NativePicker {
    com_initialized: bool,
    automation: Option<IUIAutomation>,
}

impl NativePicker {
    pub(super) fn new() -> Self {
        unsafe {
            let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        let com_hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let com_initialized = com_hr.is_ok();
        let automation = create_uia_client();
        Self {
            com_initialized,
            automation,
        }
    }

    fn automation(&mut self) -> io::Result<&IUIAutomation> {
        if self.automation.is_none() {
            self.automation = create_uia_client();
        }
        self.automation
            .as_ref()
            .ok_or_else(|| io::Error::other("Windows UI Automation is unavailable"))
    }
}

impl Drop for NativePicker {
    fn drop(&mut self) {
        self.automation = None;
        if self.com_initialized {
            unsafe { CoUninitialize() };
        }
    }
}

impl PickerBackend for NativePicker {
    fn permissions(&mut self) -> PermissionsStatus {
        PermissionsStatus {
            supported: true,
            accessibility: true,
            screen_recording: true,
        }
    }

    fn hit_test(&mut self, x: f64, y: f64, exclude_pids: &[u32]) -> io::Result<Option<HitChain>> {
        let automation = self.automation()?.clone();
        let px = x.round() as i32;
        let py = y.round() as i32;

        // First try direct UIA hit testing at the pointer.
        let hit = unsafe { automation.ElementFromPoint(POINT { x: px, y: py }).ok() };
        let pid = hit
            .as_ref()
            .and_then(|el| unsafe { el.CurrentProcessId().ok() })
            .and_then(|p| u32::try_from(p).ok());

        // If the pointer landed on one of Neha's excluded windows (such as our
        // transparent Point-and-Chat overlay), locate the frontmost non-excluded
        // window beneath `(px, py)` and descend its UIA ControlView tree to the
        // deepest element containing `(px, py)`.
        let fallback_window = find_window_at_point(px, py, exclude_pids);
        let mut elements = Vec::new();
        let target_pid;
        if pid.is_none_or(|p| exclude_pids.contains(&p)) {
            let Some(win) = fallback_window.as_ref() else {
                return Ok(None);
            };
            target_pid = win.pid;
            // For Chromium/Edge/Electron windows, anchor directly at the visible
            // `Chrome_RenderWidgetHostHWND` beneath `(px, py)`: calling
            // `ElementFromHandle` on it wakes Chromium's lazy UIA DOM tree cleanly
            // without raw `WM_GETOBJECT` leaks and skips outer browser chrome.
            if let Some(child_hwnd) = find_render_widget_child(win.hwnd, px, py)
                && is_window_responsive(child_hwnd)
                && let Ok(child_root) =
                    unsafe { automation.ElementFromHandle(WIN_HWND(child_hwnd)) }
            {
                elements = descend_element_chain(&automation, &child_root, x, y);
            }
            if elements.is_empty()
                && is_window_responsive(win.hwnd)
                && let Ok(root) = unsafe { automation.ElementFromHandle(WIN_HWND(win.hwnd)) }
            {
                elements = descend_element_chain(&automation, &root, x, y);
            }
        } else {
            let Some(leaf) = hit else {
                return Ok(None);
            };
            target_pid = pid.unwrap_or(0);
            if target_pid == 0 || exclude_pids.contains(&target_pid) {
                return Ok(None);
            }
            elements = collect_ancestor_chain(&automation, &leaf);
        }
        let window_bounds = fallback_window
            .as_ref()
            .filter(|w| w.pid == target_pid)
            .map(|w| w.bounds)
            .or_else(|| {
                elements
                    .iter()
                    .rev()
                    .find(|el| el.role == "window")
                    .map(|el| el.bounds)
            });
        let window_title = fallback_window
            .as_ref()
            .filter(|w| w.pid == target_pid && !w.title.is_empty())
            .map(|w| w.title.clone())
            .or_else(|| {
                elements
                    .iter()
                    .rev()
                    .find(|el| el.role == "window")
                    .and_then(|el| el.title.clone())
            })
            .unwrap_or_default();
        let app_name = process_display_name(target_pid).unwrap_or_else(|| window_title.clone());

        Ok(Some(HitChain {
            pid: target_pid,
            app_name,
            window_title,
            window_bounds,
            elements,
        }))
    }

    fn capture_region(
        &mut self,
        bounds: Rect,
        _exclude_pids: &[u32],
    ) -> io::Result<CapturedRegion> {
        unsafe {
            let prev_dpi = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _dpi = guard(prev_dpi, |old| {
                if !old.is_null() {
                    SetThreadDpiAwarenessContext(old);
                }
            });

            let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
            let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
            if vw <= 0 || vh <= 0 {
                return Err(io::Error::other("virtual screen unavailable"));
            }
            let virtual_rect = Rect {
                x: f64::from(vx),
                y: f64::from(vy),
                width: f64::from(vw),
                height: f64::from(vh),
            };
            let clamped = bounds.clamp_to(&virtual_rect).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "bounds outside virtual screen")
            })?;

            let src_x = clamped.x.floor() as i32;
            let src_y = clamped.y.floor() as i32;
            let width = clamped.width.ceil().max(1.0) as i32;
            let height = clamped.height.ceil().max(1.0) as i32;

            let screen_dc = GetDC(null_mut());
            if screen_dc.is_null() {
                return Err(io::Error::other("cannot open desktop DC"));
            }
            let _screen = guard(screen_dc, |dc| {
                ReleaseDC(null_mut(), dc);
            });
            let mem_dc = CreateCompatibleDC(screen_dc);
            if mem_dc.is_null() {
                return Err(io::Error::other("cannot create compatible DC"));
            }
            let _mem = guard(mem_dc, |dc| {
                DeleteDC(dc);
            });

            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = null_mut();
            let bitmap =
                CreateDIBSection(screen_dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if bitmap.is_null() || bits.is_null() {
                return Err(io::Error::other("cannot create capture DIB"));
            }
            let _bmp = guard(bitmap, |b| {
                DeleteObject(b);
            });
            let previous = SelectObject(mem_dc, bitmap);
            let hgdi_error = (-1_isize) as *mut std::ffi::c_void;
            if previous.is_null() || previous == hgdi_error {
                return Err(io::Error::other("cannot select capture bitmap"));
            }
            let _sel = guard(previous, |old| {
                SelectObject(mem_dc, old);
            });

            if BitBlt(
                mem_dc,
                0,
                0,
                width,
                height,
                screen_dc,
                src_x,
                src_y,
                SRCCOPY | CAPTUREBLT,
            ) == 0
                || GdiFlush() == 0
            {
                return Err(io::Error::other("BitBlt screen capture failed"));
            }

            let byte_len = (width as usize)
                .checked_mul(height as usize)
                .and_then(|n| n.checked_mul(4))
                .filter(|&n| n <= isize::MAX as usize)
                .ok_or_else(|| io::Error::other("capture buffer overflow"))?;
            let bgra = std::slice::from_raw_parts(bits.cast::<u8>(), byte_len);
            let mut rgba = Vec::with_capacity(byte_len);
            for px in bgra.as_chunks::<4>().0 {
                rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
            }
            crop_rgba_to_captured_region(
                &rgba,
                width as u32,
                height as u32,
                0,
                0,
                width as u32,
                height as u32,
            )
        }
    }
}

struct WindowCandidate {
    hwnd: SYS_HWND,
    pid: u32,
    title: String,
    bounds: Rect,
}

struct EnumState<'a> {
    x: i32,
    y: i32,
    exclude_pids: &'a [u32],
    found: Option<WindowCandidate>,
}

unsafe extern "system" fn enum_window_proc(hwnd: SYS_HWND, lparam: LPARAM) -> i32 {
    let state = unsafe { &mut *(lparam as *mut EnumState<'_>) };
    unsafe {
        if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
            return 1;
        }
        let root = GetAncestor(hwnd, GA_ROOT);
        if !root.is_null() && root != hwnd {
            return 1;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 || state.exclude_pids.contains(&pid) {
            return 1;
        }
        let mut rect = SYS_RECT::default();
        if GetWindowRect(hwnd, &mut rect) == 0 {
            return 1;
        }
        if state.x < rect.left
            || state.x >= rect.right
            || state.y < rect.top
            || state.y >= rect.bottom
        {
            return 1;
        }
        let width = f64::from(rect.right) - f64::from(rect.left);
        let height = f64::from(rect.bottom) - f64::from(rect.top);
        if width < 8.0 || height < 8.0 {
            return 1;
        }
        let mut buf = [0u16; 256];
        let len = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        let title = if len > 0 {
            String::from_utf16_lossy(&buf[..len as usize])
        } else {
            String::new()
        };
        state.found = Some(WindowCandidate {
            hwnd,
            pid,
            title,
            bounds: Rect {
                x: f64::from(rect.left),
                y: f64::from(rect.top),
                width,
                height,
            },
        });
        0
    }
}

fn find_window_at_point(x: i32, y: i32, exclude_pids: &[u32]) -> Option<WindowCandidate> {
    let mut state = EnumState {
        x,
        y,
        exclude_pids,
        found: None,
    };
    unsafe {
        let _ = EnumWindows(Some(enum_window_proc), (&raw mut state) as LPARAM);
    }
    state.found
}

fn process_display_name(pid: u32) -> Option<String> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let _handle = guard(handle, |h| {
            CloseHandle(h);
        });
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        if QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len) == 0 || len == 0 {
            return None;
        }
        let os = OsString::from_wide(&buf[..len as usize]);
        let stem = Path::new(&os).file_stem()?.to_string_lossy().into_owned();
        if stem.is_empty() {
            return None;
        }
        Some(prettify_exe_name(&stem))
    }
}

fn prettify_exe_name(stem: &str) -> String {
    match stem.to_ascii_lowercase().as_str() {
        "chrome" => "Google Chrome".into(),
        "msedge" => "Microsoft Edge".into(),
        "code" => "Visual Studio Code".into(),
        "firefox" => "Firefox".into(),
        "brave" => "Brave".into(),
        "arc" => "Arc".into(),
        "slack" => "Slack".into(),
        "discord" => "Discord".into(),
        "notion" => "Notion".into(),
        "windowsterminal" => "Windows Terminal".into(),
        "explorer" => "File Explorer".into(),
        _ => stem.to_owned(),
    }
}

#[allow(non_upper_case_globals)]
fn control_type_role(control_type: UIA_CONTROLTYPE_ID) -> &'static str {
    match control_type {
        UIA_ButtonControlTypeId => "button",
        UIA_CheckBoxControlTypeId => "checkbox",
        UIA_ComboBoxControlTypeId => "combobox",
        UIA_CustomControlTypeId => "group",
        UIA_DataGridControlTypeId => "datagrid",
        UIA_DataItemControlTypeId => "dataitem",
        UIA_DocumentControlTypeId => "document",
        UIA_EditControlTypeId => "edit",
        UIA_GroupControlTypeId => "group",
        UIA_HeaderControlTypeId | UIA_HeaderItemControlTypeId => "heading",
        UIA_HyperlinkControlTypeId => "hyperlink",
        UIA_ImageControlTypeId => "image",
        UIA_ListControlTypeId => "list",
        UIA_ListItemControlTypeId => "listitem",
        UIA_MenuBarControlTypeId => "menubar",
        UIA_MenuControlTypeId => "menu",
        UIA_MenuItemControlTypeId => "menuitem",
        UIA_PaneControlTypeId => "pane",
        UIA_RadioButtonControlTypeId => "radio",
        UIA_StatusBarControlTypeId => "toolbar",
        UIA_TabControlTypeId => "tabgroup",
        UIA_TabItemControlTypeId => "tabpanel",
        UIA_TableControlTypeId => "table",
        UIA_TextControlTypeId => "text",
        UIA_TitleBarControlTypeId => "toolbar",
        UIA_ToolBarControlTypeId | UIA_AppBarControlTypeId => "toolbar",
        UIA_TreeControlTypeId => "tree",
        UIA_TreeItemControlTypeId => "treeitem",
        UIA_WindowControlTypeId => "window",
        _ => "group",
    }
}

struct ChildHwndSearch {
    x: i32,
    y: i32,
    best: Option<(SYS_HWND, f64)>,
}

unsafe extern "system" fn enum_render_widget_proc(hwnd: SYS_HWND, lparam: LPARAM) -> i32 {
    let state = unsafe { &mut *(lparam as *mut ChildHwndSearch) };
    unsafe {
        if IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        let mut rect = SYS_RECT::default();
        if GetWindowRect(hwnd, &mut rect) == 0 {
            return 1;
        }
        if state.x < rect.left
            || state.x >= rect.right
            || state.y < rect.top
            || state.y >= rect.bottom
        {
            return 1;
        }
        let width = f64::from(rect.right) - f64::from(rect.left);
        let height = f64::from(rect.bottom) - f64::from(rect.top);
        if width < 8.0 || height < 8.0 {
            return 1;
        }
        let mut class_buf = [0u16; 128];
        let len = GetClassNameW(hwnd, class_buf.as_mut_ptr(), class_buf.len() as i32);
        if len <= 0 {
            return 1;
        }
        let class_name = String::from_utf16_lossy(&class_buf[..len as usize]);
        if class_name.starts_with("Chrome_RenderWidgetHostHWND") {
            let area = width * height;
            if state.best.is_none_or(|(_, best_area)| area < best_area) {
                state.best = Some((hwnd, area));
            }
        }
        1
    }
}

fn find_render_widget_child(parent: SYS_HWND, x: i32, y: i32) -> Option<SYS_HWND> {
    let mut state = ChildHwndSearch { x, y, best: None };
    unsafe {
        let _ = EnumChildWindows(
            parent,
            Some(enum_render_widget_proc),
            (&raw mut state) as LPARAM,
        );
    }
    state.best.map(|(hwnd, _)| hwnd)
}

fn is_window_responsive(hwnd: SYS_HWND) -> bool {
    let mut result = 0usize;
    unsafe {
        SendMessageTimeoutW(
            hwnd,
            WM_NULL,
            0,
            0,
            SMTO_ABORTIFHUNG,
            HWND_PING_TIMEOUT_MS,
            &raw mut result,
        ) != 0
    }
}

fn read_uia_bounds(element: &IUIAutomationElement) -> Option<Rect> {
    let rect = unsafe { element.CurrentBoundingRectangle().ok()? };
    let bounds = Rect {
        x: f64::from(rect.left),
        y: f64::from(rect.top),
        width: f64::from(rect.right) - f64::from(rect.left),
        height: f64::from(rect.bottom) - f64::from(rect.top),
    };
    bounds.is_valid().then_some(bounds)
}

fn read_uia_element(
    element: &IUIAutomationElement,
    allow_text_pattern: bool,
) -> Option<RawElement> {
    let bounds = read_uia_bounds(element)?;
    let role = unsafe { element.CurrentControlType().ok() }
        .map(control_type_role)
        .unwrap_or("group")
        .to_owned();
    let is_password =
        unsafe { element.CurrentIsPassword().ok() }.is_some_and(|flag| flag.as_bool());

    let query_text_pattern =
        allow_text_pattern && !matches!(role.as_str(), "window" | "document" | "pane");
    let (title, value) = if is_password {
        (None, None)
    } else {
        let name = unsafe { element.CurrentName().ok() }
            .map(|b| String::from_utf16_lossy(&b))
            .filter(|s| !s.trim().is_empty());
        let value = unsafe {
            element
                .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                .ok()
                .and_then(|pat| pat.CurrentValue().ok())
                .map(|b| String::from_utf16_lossy(&b))
                .filter(|s| !s.trim().is_empty())
        }
        .or_else(|| {
            if !query_text_pattern {
                return None;
            }
            unsafe {
                element
                    .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                    .ok()
                    .and_then(|pat| pat.DocumentRange().ok())
                    .and_then(|range| range.GetText(MAX_TEXT_PREVIEW_CHARS as i32).ok())
                    .map(|b| String::from_utf16_lossy(&b))
                    .filter(|s| !s.trim().is_empty())
            }
        });
        (name, value)
    };

    Some(RawElement {
        role,
        subrole: None,
        title,
        value,
        description: None,
        url: None,
        bounds,
        is_password,
    })
}

fn collect_ancestor_chain(
    automation: &IUIAutomation,
    leaf: &IUIAutomationElement,
) -> Vec<RawElement> {
    let mut elements = Vec::new();
    let Ok(walker) = (unsafe { automation.ControlViewWalker() }) else {
        if let Some(raw) = read_uia_element(leaf, true) {
            elements.push(raw);
        }
        return elements;
    };
    let mut current = Some(leaf.clone());
    for depth in 0..MAX_ANCESTOR_DEPTH {
        let Some(node) = current else {
            break;
        };
        if let Some(raw) = read_uia_element(&node, depth <= MAX_TEXT_PATTERN_LEAF_DEPTH) {
            let is_window = raw.role == "window";
            elements.push(raw);
            if is_window {
                break;
            }
        }
        current = unsafe { walker.GetParentElement(&node).ok() };
    }
    elements
}

struct DescentSearch<'a> {
    walker: &'a IUIAutomationTreeWalker,
    x: f64,
    y: f64,
    deadline: Instant,
    visited: usize,
    best_path: Vec<IUIAutomationElement>,
    best_area: f64,
    best_depth: usize,
}

impl DescentSearch<'_> {
    fn budget_exhausted(&self) -> bool {
        self.visited >= MAX_VISITED_NODES || Instant::now() >= self.deadline
    }

    fn record_candidate(&mut self, path: &[IUIAutomationElement], area: f64) {
        let depth = path.len();
        let strictly_smaller = area < self.best_area - 1.0;
        let similar_and_deeper = (area - self.best_area).abs() <= 1.0 && depth > self.best_depth;
        if self.best_path.is_empty() || strictly_smaller || similar_and_deeper {
            self.best_path = path.to_vec();
            self.best_area = area;
            self.best_depth = depth;
        }
    }

    fn dfs(&mut self, node: &IUIAutomationElement, path: &mut Vec<IUIAutomationElement>) {
        if path.len() >= MAX_DESCENT_DEPTH || self.budget_exhausted() {
            return;
        }
        let Ok(first_child) = (unsafe { self.walker.GetFirstChildElement(node) }) else {
            return;
        };
        let mut cursor = Some(first_child);
        let mut containing: Vec<(IUIAutomationElement, f64)> = Vec::new();
        for _ in 0..MAX_SIBLINGS_PER_LEVEL {
            if self.budget_exhausted() {
                break;
            }
            let Some(child) = cursor else {
                break;
            };
            self.visited += 1;
            if let Some(bounds) = read_uia_bounds(&child)
                && bounds.contains(self.x, self.y)
            {
                containing.push((child.clone(), bounds.area()));
            }
            cursor = unsafe { self.walker.GetNextSiblingElement(&child).ok() };
        }
        if containing.is_empty() {
            return;
        }
        containing.sort_by(|a, b| a.1.total_cmp(&b.1));
        for (child, area) in containing.into_iter().take(MAX_BRANCHES_PER_LEVEL) {
            if self.budget_exhausted() {
                break;
            }
            path.push(child.clone());
            self.record_candidate(path, area);
            self.dfs(&child, path);
            path.pop();
        }
    }
}

/// Descends a target window's UIA ControlView tree with a budgeted multi-branch
/// search that reads only bounding rectangles during traversal and materializes
/// rich UIA metadata only along the tightest winning path.
fn descend_element_chain(
    automation: &IUIAutomation,
    root: &IUIAutomationElement,
    x: f64,
    y: f64,
) -> Vec<RawElement> {
    let Ok(walker) = (unsafe { automation.ControlViewWalker() }) else {
        return read_uia_element(root, true).into_iter().collect();
    };
    let mut path = vec![root.clone()];
    let mut search = DescentSearch {
        walker: &walker,
        x,
        y,
        deadline: Instant::now() + MAX_DESCENT_DURATION,
        visited: 0,
        best_path: path.clone(),
        best_area: read_uia_bounds(root).map_or(f64::INFINITY, |b| b.area()),
        best_depth: 1,
    };
    search.dfs(root, &mut path);

    let mut elements = Vec::new();
    for (depth_from_leaf, elem) in search
        .best_path
        .into_iter()
        .rev()
        .take(MAX_MATERIALIZED_ELEMENTS)
        .enumerate()
    {
        if let Some(raw) = read_uia_element(&elem, depth_from_leaf <= MAX_TEXT_PATTERN_LEAF_DEPTH) {
            elements.push(raw);
        }
    }
    elements
}
