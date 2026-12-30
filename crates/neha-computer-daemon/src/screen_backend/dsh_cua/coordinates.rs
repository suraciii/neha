//! Agent-owned mapping from observed screenshot pixels or integer ratios to
//! native window coordinates.
//!
//! Mirrors DSH's `coordinates.ts`: a window's observed geometry is kept so a
//! relative coordinate (0..=999 thousandths) can map without a screenshot,
//! while an absolute pixel coordinate must bind to the exact image dimensions
//! of the latest successful `app_observe` screenshot. A window size change
//! clears that image binding instead of silently scaling a stale point.

use std::collections::HashMap;

use super::protocol::NativeError;

/// One window's known geometry and latest screenshot image dimensions.
#[derive(Clone, Debug, PartialEq)]
struct Frame {
    /// Native window size in the helper's coordinate space (macOS points or
    /// Windows pixels), including the title bar.
    width: f64,
    height: f64,
    /// Encoded image dimensions last shown to the Model.
    image: Option<(u32, u32)>,
}

/// Per-Bot coordinate cache keyed by `appHandle` then `windowId`.
#[derive(Default, Debug)]
pub(crate) struct Coordinates {
    apps: HashMap<String, HashMap<String, Frame>>,
}

impl Coordinates {
    /// Updates known window geometry from a fresh `listWindows`/`getState`.
    ///
    /// A scoped observation passes `scoped_window` as `Some(window_id)`:
    /// other windows keep their prior geometry unless the observation also
    /// lists them. A window whose size changed loses its screenshot binding,
    /// so an absolute coordinate needs a fresh screenshot.
    pub(crate) fn observe(
        &mut self,
        app: &str,
        windows: &[(String, f64, f64)],
        scoped_window: Option<&str>,
    ) {
        let previous = self.apps.get(app);
        let mut current: HashMap<String, Frame> = match scoped_window {
            Some(_) => previous.cloned().unwrap_or_default(),
            None => HashMap::new(),
        };
        if let Some(window) = scoped_window
            && !windows.iter().any(|(id, _, _)| id == window)
        {
            current.remove(window);
        }
        for (id, width, height) in windows {
            if !width.is_finite() || !height.is_finite() || *width <= 0.0 || *height <= 0.0 {
                continue;
            }
            let old = previous.and_then(|frames| frames.get(id));
            let frame = match old {
                Some(old) if old.width == *width && old.height == *height => old.clone(),
                _ => Frame {
                    width: *width,
                    height: *height,
                    image: None,
                },
            };
            current.insert(id.clone(), frame);
        }
        self.apps.insert(app.to_owned(), current);
    }

    /// Binds the exact image the Model received to its native window bounds.
    pub(crate) fn screenshot(
        &mut self,
        app: &str,
        window: &str,
        bounds_width: f64,
        bounds_height: f64,
        image_width: u32,
        image_height: u32,
    ) -> Result<(), NativeError> {
        if !bounds_width.is_finite()
            || !bounds_height.is_finite()
            || bounds_width <= 0.0
            || bounds_height <= 0.0
            || image_width == 0
            || image_height == 0
        {
            return Err(NativeError::refused(
                "NATIVE_PROTOCOL",
                "the screenshot carried invalid window or image dimensions",
            ));
        }
        self.apps.entry(app.to_owned()).or_default().insert(
            window.to_owned(),
            Frame {
                width: bounds_width,
                height: bounds_height,
                image: Some((image_width, image_height)),
            },
        );
        Ok(())
    }

    /// Converts one model coordinate into the helper's native window space.
    pub(crate) fn convert(
        &self,
        app: &str,
        window: &str,
        x: u32,
        y: u32,
        relative: bool,
    ) -> Result<(f64, f64), NativeError> {
        let frame = self.frame(app, window)?;
        Ok((
            convert_axis(frame, x, relative, Axis::Width)?,
            convert_axis(frame, y, relative, Axis::Height)?,
        ))
    }

    /// Forgets every window the helper handle owned when its application
    /// exited or restarted.
    pub(crate) fn forget_app(&mut self, app: &str) {
        self.apps.remove(app);
    }

    fn frame(&self, app: &str, window: &str) -> Result<&Frame, NativeError> {
        let frame = self
            .apps
            .get(app)
            .and_then(|frames| frames.get(window))
            .filter(|frame| frame.width > 0.0 && frame.height > 0.0);
        frame.ok_or_else(|| {
            NativeError::refused(
                "STALE_SNAPSHOT",
                "read fresh window state before coordinate input",
            )
        })
    }
}

enum Axis {
    Width,
    Height,
}

fn convert_axis(frame: &Frame, value: u32, relative: bool, axis: Axis) -> Result<f64, NativeError> {
    let native = match axis {
        Axis::Width => frame.width,
        Axis::Height => frame.height,
    };
    if relative {
        if value > 999 {
            return Err(NativeError::refused(
                "INVALID_ARGUMENT",
                "a relative coordinate must be an integer from 0 to 999",
            ));
        }
        // Mirror DSH: integer thousandths of the window size, clamped so a
        // 999 never lands one pixel past the last native coordinate.
        Ok((f64::from(value) / 1000.0 * native).min((native - 1.0).max(0.0)))
    } else {
        let Some((pixels_x, pixels_y)) = frame.image else {
            return Err(NativeError::refused(
                "SCREENSHOT_REQUIRED",
                "take a fresh screenshot before using absolute pixel coordinates, or use relative coordinates",
            ));
        };
        let pixels = match axis {
            Axis::Width => pixels_x,
            Axis::Height => pixels_y,
        };
        if value >= pixels {
            return Err(NativeError::refused(
                "INVALID_ARGUMENT",
                "the coordinate is outside the latest screenshot",
            ));
        }
        Ok(f64::from(value) * native / f64::from(pixels))
    }
}

#[cfg(test)]
mod tests {
    use super::Coordinates;

    #[test]
    fn relative_coordinates_map_without_a_screenshot_and_clamp_at_the_edge() {
        let mut coordinates = Coordinates::default();
        coordinates.observe("app", &[("w1".to_owned(), 800.0, 600.0)], None);
        assert_eq!(
            coordinates.convert("app", "w1", 500, 500, true).unwrap(),
            (400.0, 300.0)
        );
        let (x, y) = coordinates.convert("app", "w1", 999, 999, true).unwrap();
        assert_eq!((x, y), (799.0, 599.0));
        let error = coordinates.convert("app", "w1", 1000, 1, true).unwrap_err();
        assert_eq!(error.code, "INVALID_ARGUMENT");
        // An unknown window has no geometry to map.
        assert_eq!(
            coordinates
                .convert("app", "missing", 1, 1, true)
                .unwrap_err()
                .code,
            "STALE_SNAPSHOT"
        );
    }

    #[test]
    fn absolute_coordinates_require_the_latest_screenshot_and_scale_from_it() {
        let mut coordinates = Coordinates::default();
        coordinates.observe("app", &[("w1".to_owned(), 1000.0, 500.0)], None);
        let error = coordinates.convert("app", "w1", 10, 10, false).unwrap_err();
        assert_eq!(error.code, "SCREENSHOT_REQUIRED");

        // The Model saw a 500x250 image of a 1000x500 window.
        coordinates
            .screenshot("app", "w1", 1000.0, 500.0, 500, 250)
            .unwrap();
        assert_eq!(
            coordinates.convert("app", "w1", 100, 50, false).unwrap(),
            (200.0, 100.0)
        );
        // A point at the image edge is outside the image.
        assert_eq!(
            coordinates
                .convert("app", "w1", 500, 10, false)
                .unwrap_err()
                .code,
            "INVALID_ARGUMENT"
        );

        // A size change drops the old image binding and needs a fresh one.
        coordinates.observe("app", &[("w1".to_owned(), 1024.0, 512.0)], None);
        assert_eq!(
            coordinates
                .convert("app", "w1", 100, 50, false)
                .unwrap_err()
                .code,
            "SCREENSHOT_REQUIRED"
        );
        assert_eq!(
            coordinates.convert("app", "w1", 500, 500, true).unwrap(),
            (512.0, 256.0)
        );
    }

    #[test]
    fn a_window_move_keeps_the_size_mapping_and_a_close_forgets_it() {
        let mut coordinates = Coordinates::default();
        coordinates.observe("app", &[("w1".to_owned(), 800.0, 600.0)], None);
        coordinates
            .screenshot("app", "w1", 800.0, 600.0, 400, 300)
            .unwrap();
        // 200x150 image of the same size window: same binding survives when
        // the bounds do not change.
        coordinates
            .screenshot("app", "w1", 800.0, 600.0, 200, 150)
            .unwrap();
        assert_eq!(
            coordinates.convert("app", "w1", 20, 15, false).unwrap(),
            (80.0, 60.0)
        );
        // A scoped observation whose window closed removes its frame.
        coordinates.observe("app", &[], Some("w1"));
        assert_eq!(
            coordinates
                .convert("app", "w1", 1, 1, true)
                .unwrap_err()
                .code,
            "STALE_SNAPSHOT"
        );
    }
}
