//! A capture backend that serves canned monitors, windows and cursor, for tests.

use image::{Rgba, RgbaImage};

use crate::geometry::{PxPoint, PxRect};
use crate::{CaptureBackend, CaptureError, MonitorFrame, MonitorInfo, WindowInfo};

/// Builder-style fake. The first monitor added is the primary one; ids count up from 0.
#[derive(Debug, Clone, Default)]
pub struct FakeBackend {
    frames: Vec<MonitorFrame>,
    windows: Vec<WindowInfo>,
    cursor: Option<PxPoint>,
}

impl FakeBackend {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a monitor filled with one colour.
    #[must_use]
    pub fn with_monitor(self, rect: PxRect, scale_factor: f32, rgba: [u8; 4]) -> Self {
        let image = RgbaImage::from_pixel(rect.width, rect.height, Rgba(rgba));
        self.with_monitor_image(rect, scale_factor, image)
    }

    /// Adds a monitor showing `image`, which should be `rect`'s size.
    #[must_use]
    pub fn with_monitor_image(mut self, rect: PxRect, scale_factor: f32, image: RgbaImage) -> Self {
        let id = u32::try_from(self.frames.len()).unwrap_or(u32::MAX);
        self.frames.push(MonitorFrame {
            monitor: MonitorInfo {
                id,
                name: format!("Fake {id}"),
                rect,
                scale_factor,
                is_primary: id == 0,
            },
            image,
        });
        self
    }

    /// Adds a window; a higher `z` is nearer the front.
    #[must_use]
    pub fn with_window(self, id: u32, title: &str, rect: PxRect, z: i32) -> Self {
        self.push_window(id, title, rect, z, false)
    }

    /// Adds the window that has keyboard focus.
    #[must_use]
    pub fn with_focused_window(self, id: u32, title: &str, rect: PxRect, z: i32) -> Self {
        self.push_window(id, title, rect, z, true)
    }

    #[must_use]
    pub fn with_cursor(mut self, p: PxPoint) -> Self {
        self.cursor = Some(p);
        self
    }

    fn push_window(mut self, id: u32, title: &str, rect: PxRect, z: i32, is_focused: bool) -> Self {
        self.windows.push(WindowInfo {
            id,
            app_name: "fake".to_owned(),
            title: title.to_owned(),
            rect,
            z,
            is_focused,
        });
        self
    }
}

impl CaptureBackend for FakeBackend {
    fn monitors(&self) -> Result<Vec<MonitorInfo>, CaptureError> {
        Ok(self.frames.iter().map(|f| f.monitor.clone()).collect())
    }

    fn capture_monitors(&self) -> Result<Vec<MonitorFrame>, CaptureError> {
        Ok(self.frames.clone())
    }

    fn windows(&self) -> Result<Vec<WindowInfo>, CaptureError> {
        Ok(self.windows.clone())
    }

    fn cursor_position(&self) -> Result<Option<PxPoint>, CaptureError> {
        Ok(self.cursor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_backend_cannot_snapshot() {
        assert!(matches!(
            FakeBackend::new().snapshot(),
            Err(CaptureError::NoMonitors)
        ));
    }

    #[test]
    fn mismatched_image_size_is_rejected() {
        let b = FakeBackend::new().with_monitor_image(
            PxRect::new(0, 0, 4, 4),
            1.0,
            RgbaImage::new(2, 2),
        );
        assert!(matches!(
            b.snapshot(),
            Err(CaptureError::SizeMismatch { .. })
        ));
    }

    #[test]
    fn lists_what_it_was_given() {
        let b = FakeBackend::new()
            .with_monitor(PxRect::new(0, 0, 2, 2), 1.25, [1, 2, 3, 4])
            .with_monitor(PxRect::new(2, 0, 2, 2), 1.0, [0; 4])
            .with_cursor(PxPoint::new(1, 1));
        let m = b.monitors().unwrap();
        assert_eq!(m.len(), 2);
        assert!(m[0].is_primary && !m[1].is_primary);
        assert_eq!(b.cursor_position().unwrap(), Some(PxPoint::new(1, 1)));
    }
}
