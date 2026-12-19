//! The Windows backend: monitors and windows through `xcap`, the cursor through `GetCursorPos`.
//!
//! The app must be per-monitor DPI aware (winit sets this at start-up) so every coordinate here
//! is in physical pixels.

use crate::geometry::{PxPoint, PxRect};
use crate::{CaptureBackend, CaptureError, MonitorFrame, MonitorInfo, WindowInfo};

/// Captures the real desktop.
#[derive(Debug, Clone, Copy, Default)]
pub struct WindowsBackend;

impl WindowsBackend {
    pub fn new() -> Self {
        Self
    }
}

fn err(e: impl std::fmt::Display) -> CaptureError {
    CaptureError::Backend(e.to_string())
}

fn monitor_info(m: &xcap::Monitor) -> Result<MonitorInfo, xcap::XCapError> {
    let name = m
        .friendly_name()
        .ok()
        .filter(|n| !n.trim().is_empty())
        .map_or_else(|| m.name(), Ok)?;
    Ok(MonitorInfo {
        id: m.id()?,
        name,
        rect: PxRect::new(m.x()?, m.y()?, m.width()?, m.height()?),
        scale_factor: m.scale_factor()?,
        is_primary: m.is_primary()?,
    })
}

impl CaptureBackend for WindowsBackend {
    fn monitors(&self) -> Result<Vec<MonitorInfo>, CaptureError> {
        xcap::Monitor::all()
            .map_err(err)?
            .iter()
            .map(|m| monitor_info(m).map_err(err))
            .collect()
    }

    fn capture_monitors(&self) -> Result<Vec<MonitorFrame>, CaptureError> {
        // xcap's monitor handles are not `Send`, so monitors are grabbed one after another.
        xcap::Monitor::all()
            .map_err(err)?
            .iter()
            .map(|m| {
                let monitor = monitor_info(m).map_err(err)?;
                let image = m.capture_image().map_err(err)?;
                Ok(MonitorFrame { monitor, image })
            })
            .collect()
    }

    fn windows(&self) -> Result<Vec<WindowInfo>, CaptureError> {
        let own_pid = std::process::id();
        let all = xcap::Window::all().map_err(err)?;
        // `Window::all` follows EnumWindows, which walks top-level windows front to back, so the
        // index gives the z-order without xcap's per-window `z()` (which re-enumerates each time).
        let count = i32::try_from(all.len()).unwrap_or(i32::MAX);
        let mut out = Vec::with_capacity(all.len());
        for (i, w) in (0..count).zip(&all) {
            let info = (|| -> Result<Option<WindowInfo>, xcap::XCapError> {
                if w.pid()? == own_pid || w.is_minimized()? {
                    return Ok(None);
                }
                let rect = PxRect::new(w.x()?, w.y()?, w.width()?, w.height()?);
                if rect.is_empty() {
                    return Ok(None);
                }
                Ok(Some(WindowInfo {
                    id: w.id()?,
                    app_name: w.app_name().unwrap_or_default(),
                    title: w.title().unwrap_or_default(),
                    rect,
                    z: count - i,
                    is_focused: w.is_focused().unwrap_or(false),
                }))
            })();
            match info {
                Ok(Some(info)) => out.push(info),
                Ok(None) => {}
                Err(e) => tracing::debug!(error = %e, "skipping a window"),
            }
        }
        Ok(out)
    }

    fn cursor_position(&self) -> Result<Option<PxPoint>, CaptureError> {
        Ok(ffi::cursor_position())
    }
}

#[allow(unsafe_code)]
mod ffi {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;

    use crate::geometry::PxPoint;

    /// The cursor position in physical virtual-desktop pixels (the process is DPI aware).
    pub(super) fn cursor_position() -> Option<PxPoint> {
        let mut p = POINT { x: 0, y: 0 };
        // SAFETY: `p` is a valid, writable POINT for the duration of the call.
        let ok = unsafe { GetCursorPos(&raw mut p) };
        (ok != 0).then_some(PxPoint::new(p.x, p.y))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs an interactive desktop with at least one display, so it is ignored by default.
    /// Run with `cargo test -p sc-capture -- --ignored`.
    #[test]
    #[ignore = "needs an interactive Windows desktop"]
    fn lists_and_captures_at_least_one_monitor() {
        let b = WindowsBackend::new();
        let monitors = b.monitors().unwrap();
        assert_ne!(monitors.len(), 0);
        assert!(monitors.iter().all(|m| !m.rect.is_empty()));
        let snap = b.snapshot().unwrap();
        assert_eq!(snap.frames().len(), monitors.len());
        assert!(snap.crop(&snap.primary_monitor().monitor.rect).is_some());
    }

    #[test]
    fn cursor_position_does_not_fail() {
        // On a headless session GetCursorPos can fail; that must surface as `None`, not an error.
        assert!(WindowsBackend::new().cursor_position().is_ok());
    }
}
