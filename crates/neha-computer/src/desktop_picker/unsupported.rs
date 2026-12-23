//! Stub desktop picker backend for platforms without a native companion surface.

use std::io;

use super::{CapturedRegion, HitChain, PermissionsStatus, PickerBackend, Rect};

pub(super) struct NativePicker;

impl NativePicker {
    pub(super) fn new() -> Self {
        Self
    }
}

impl PickerBackend for NativePicker {
    fn permissions(&mut self) -> PermissionsStatus {
        PermissionsStatus {
            supported: false,
            accessibility: false,
            screen_recording: false,
        }
    }

    fn hit_test(
        &mut self,
        _x: f64,
        _y: f64,
        _exclude_pids: &[u32],
    ) -> io::Result<Option<HitChain>> {
        Ok(None)
    }

    fn capture_region(
        &mut self,
        _bounds: Rect,
        _exclude_pids: &[u32],
    ) -> io::Result<CapturedRegion> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "desktop point-and-chat is only available on macOS and Windows",
        ))
    }
}
