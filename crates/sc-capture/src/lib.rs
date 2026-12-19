//! Screen capture: the [`CaptureBackend`] trait, the Windows backend, a fake backend for tests,
//! and the pure selection maths the capture overlay relies on.
//!
//! Everything here works in physical virtual-desktop pixels (see [`geometry`]). A capture starts
//! by taking a [`Snapshot`]: every monitor's pixels, the visible windows and the cursor, frozen at
//! one moment. The overlay then picks a rectangle and [`Snapshot::crop`] cuts it out.

pub mod cursor;
pub mod fake;
pub mod geometry;
mod snapshot;
#[cfg(windows)]
mod windows;

use std::time::SystemTime;

pub use fake::FakeBackend;
pub use geometry::{MonitorMapping, PxPoint, PxRect};
pub use image::RgbaImage;
pub use snapshot::Snapshot;
#[cfg(windows)]
pub use windows::{
    WindowsBackend, bring_to_front, exclude_from_capture, supports_capture_exclusion,
};

/// Off Windows there is no foreground lock to work around.
#[cfg(not(windows))]
pub fn bring_to_front(_window_title: &str) -> bool {
    false
}

/// Off Windows windows cannot be excluded from capture; callers hide them instead.
#[cfg(not(windows))]
pub fn exclude_from_capture(_hwnd: isize, _exclude: bool) -> bool {
    false
}

#[cfg(not(windows))]
pub fn supports_capture_exclusion() -> bool {
    false
}

/// A display attached to the desktop.
#[derive(Debug, Clone, PartialEq)]
pub struct MonitorInfo {
    /// Backend-specific identifier, stable while the monitor stays connected.
    pub id: u32,
    /// Position in the OS monitor enumeration (`EnumDisplayMonitors` order on Windows), kept even
    /// when other monitors fail to capture, so it still matches the UI toolkit's monitor list.
    pub index: usize,
    /// Human-readable name, such as `DELL U2720Q`.
    pub name: String,
    /// Position and size in virtual-desktop pixels.
    pub rect: PxRect,
    /// DPI scale: 1.0 at 96 DPI, 1.5 at 144 DPI.
    pub scale_factor: f32,
    pub is_primary: bool,
}

/// A visible top-level window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowInfo {
    pub id: u32,
    /// Executable or application name, such as `Code` or `firefox`.
    pub app_name: String,
    pub title: String,
    /// Bounds in virtual-desktop pixels, without the invisible resize border where the OS reports it.
    pub rect: PxRect,
    /// Stacking order: a higher value is nearer the front.
    pub z: i32,
    /// True for the window that had keyboard focus.
    pub is_focused: bool,
}

/// One monitor's pixels at the moment of capture.
#[derive(Debug, Clone)]
pub struct MonitorFrame {
    pub monitor: MonitorInfo,
    /// RGBA pixels, exactly `monitor.rect.width` × `monitor.rect.height`.
    pub image: RgbaImage,
}

/// Errors from a capture backend.
#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    #[error("no monitors were found")]
    NoMonitors,
    #[error("monitor {name} returned a {got_w}x{got_h} image, expected {want_w}x{want_h}")]
    SizeMismatch {
        name: String,
        got_w: u32,
        got_h: u32,
        want_w: u32,
        want_h: u32,
    },
    #[error("capture backend failed: {0}")]
    Backend(String),
}

/// Where pixels come from. The Windows backend talks to the OS; [`FakeBackend`] serves canned
/// images so the selection maths can be tested anywhere.
///
/// # Errors
///
/// Every method returns [`CaptureError::Backend`] when the OS call fails;
/// [`CaptureBackend::snapshot`] also reports [`CaptureError::NoMonitors`] and
/// [`CaptureError::SizeMismatch`].
#[allow(clippy::missing_errors_doc)] // documented once on the trait
pub trait CaptureBackend {
    /// Monitors with their position, size, scale and name.
    fn monitors(&self) -> Result<Vec<MonitorInfo>, CaptureError>;

    /// Grabs every monitor. The outer error means the monitors could not be listed; each inner
    /// result is one monitor, so one failing display does not lose the others.
    fn capture_monitors(&self) -> Result<Vec<Result<MonitorFrame, CaptureError>>, CaptureError>;

    /// Visible, non-minimised top-level windows of other processes, front-most first.
    fn windows(&self) -> Result<Vec<WindowInfo>, CaptureError>;

    /// Cursor position in virtual-desktop pixels, if known.
    fn cursor_position(&self) -> Result<Option<PxPoint>, CaptureError>;

    /// Freezes the desktop: monitors first (so menus and tooltips survive), then windows and cursor.
    /// A monitor that fails, or returns an image of the wrong size, is logged and left out; the
    /// snapshot fails only when no monitor succeeds. Window or cursor failures are logged and leave
    /// those parts empty.
    fn snapshot(&self) -> Result<Snapshot, CaptureError> {
        let started = std::time::Instant::now();
        let mut first_error = None;
        let mut frames = Vec::new();
        for result in self.capture_monitors()? {
            let checked = result.and_then(|f| {
                let want = f.monitor.rect;
                if f.image.width() == want.width && f.image.height() == want.height {
                    Ok(f)
                } else {
                    Err(CaptureError::SizeMismatch {
                        name: f.monitor.name.clone(),
                        got_w: f.image.width(),
                        got_h: f.image.height(),
                        want_w: want.width,
                        want_h: want.height,
                    })
                }
            });
            match checked {
                Ok(f) => frames.push(f),
                Err(e) => {
                    tracing::warn!(error = %e, "skipping a monitor that could not be captured");
                    first_error.get_or_insert(e);
                }
            }
        }
        if frames.is_empty() {
            return Err(first_error.unwrap_or(CaptureError::NoMonitors));
        }
        let taken_at = SystemTime::now();
        let pixels_ms = started.elapsed().as_millis();
        let windows = self.windows().unwrap_or_else(|e| {
            tracing::warn!(error = %e, "listing windows failed");
            Vec::new()
        });
        let cursor = self.cursor_position().unwrap_or_else(|e| {
            tracing::warn!(error = %e, "reading the cursor position failed");
            None
        });
        tracing::debug!(
            pixels_ms,
            total_ms = started.elapsed().as_millis(),
            "snapshot timings"
        );
        Ok(Snapshot::new(frames, windows, cursor, taken_at))
    }
}
