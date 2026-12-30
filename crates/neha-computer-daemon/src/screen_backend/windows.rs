//! Primary display capture and viewer input in the active interactive session.

// FFI: Win32 GDI, DPI awareness, Desktop, and input APIs.
#![allow(unsafe_code)]

use scopeguard::guard;
use std::{
    io,
    mem::{size_of, size_of_val},
    ptr::null_mut,
};
use windows_sys::Win32::{
    Graphics::Gdi::*,
    System::{RemoteDesktop::*, StationsAndDesktops::*, Threading::GetCurrentProcessId},
    UI::{
        HiDpi::*,
        WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN},
    },
};

mod input;
pub(super) use input::{control_available, inject};

// Capture and hit testing must both see physical pixels. The daemon may already
// have a process-wide DPI policy and can reuse the calling thread for other work.
fn physical_pixels() -> io::Result<impl Drop> {
    unsafe {
        let previous = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        if previous.is_null() {
            return Err(io::Error::other("per-monitor DPI awareness unavailable"));
        }
        Ok(guard(previous, |context| {
            SetThreadDpiAwarenessContext(context);
        }))
    }
}

fn unavailable() -> io::Error {
    io::Error::other("the screen is locked or unavailable")
}

fn check_desktop() -> io::Result<()> {
    // A disconnected RDP session may still have a Default input desktop.
    // Query our session, then require the interactive desktop by name (UAC
    // and the lock screen run on a different desktop, even for an admin).
    unsafe {
        let mut session = 0;
        if ProcessIdToSessionId(GetCurrentProcessId(), &mut session) == 0 || session == 0 {
            return Err(unavailable());
        }
        let mut state = null_mut();
        let mut size = 0;
        if WTSQuerySessionInformationW(
            null_mut(),
            WTS_CURRENT_SESSION,
            WTSConnectState,
            &mut state,
            &mut size,
        ) == 0
            || state.is_null()
        {
            return Err(unavailable());
        }
        let _state = guard(state, |p| WTSFreeMemory(p.cast()));
        if size as usize != size_of::<WTS_CONNECTSTATE_CLASS>()
            || state.cast::<WTS_CONNECTSTATE_CLASS>().read_unaligned() != WTSActive
        {
            return Err(unavailable());
        }
        let desktop = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS);
        if desktop.is_null() {
            return Err(unavailable());
        }
        let _desktop = guard(desktop, |d| {
            CloseDesktop(d);
        });
        let mut name = [0_u16; 32];
        if GetUserObjectInformationW(
            desktop,
            UOI_NAME,
            name.as_mut_ptr().cast(),
            size_of_val(&name) as u32,
            &mut size,
        ) == 0
            || !String::from_utf16_lossy(
                &name[..name.iter().position(|&c| c == 0).unwrap_or(name.len())],
            )
            .eq_ignore_ascii_case("Default")
        {
            return Err(unavailable());
        }
    }
    Ok(())
}

pub(super) fn capture() -> io::Result<neha_computer::picture::CapturedPicture> {
    // All handles below are local to this thread and dropped in reverse order.
    // The top-down, 32-bit DIB guarantees four bytes per pixel without padding.
    unsafe {
        check_desktop()?;
        let _dpi = physical_pixels()?;
        let width = GetSystemMetrics(SM_CXSCREEN);
        let height = GetSystemMetrics(SM_CYSCREEN);
        if width <= 0 || height <= 0 {
            return Err(unavailable());
        }
        let screen = GetDC(null_mut());
        if screen.is_null() {
            return Err(unavailable());
        }
        let _screen = guard(screen, |dc| {
            ReleaseDC(null_mut(), dc);
        });
        let dc = CreateCompatibleDC(screen);
        if dc.is_null() {
            return Err(unavailable());
        }
        let _dc = guard(dc, |dc| {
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
        let bitmap = CreateDIBSection(screen, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if bitmap.is_null() {
            return Err(unavailable());
        }
        let _bitmap = guard(bitmap, |b| {
            DeleteObject(b);
        });
        let previous = SelectObject(dc, bitmap);
        if previous.is_null() || bits.is_null() {
            return Err(unavailable());
        }
        let _selection = guard(previous, |old| {
            SelectObject(dc, old);
        });
        if BitBlt(dc, 0, 0, width, height, screen, 0, 0, SRCCOPY | CAPTUREBLT) == 0
            || GdiFlush() == 0
        {
            return Err(unavailable());
        }
        check_desktop()?;
        let size = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
            .filter(|&n| n <= isize::MAX as usize)
            .ok_or_else(unavailable)?;
        let mut rgb = Vec::with_capacity(size / 4 * 3);
        for pixel in std::slice::from_raw_parts(bits.cast::<u8>(), size).chunks_exact(4) {
            rgb.extend_from_slice(&[pixel[2], pixel[1], pixel[0]]);
        }
        neha_computer::picture::encode_captured(rgb, width as u32, height as u32)
            .map_err(io::Error::other)
    }
}
