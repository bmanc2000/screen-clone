//! The Windows backend: monitors and windows through `xcap`, the cursor through `GetCursorPos`.
//!
//! The calling thread must be per-monitor DPI aware, or `GetCursorPos` and window bounds come
//! back in scaled (logical) units on high-DPI monitors. winit makes the process per-monitor aware
//! at start-up; [`WindowsBackend::new`] logs a warning if the calling thread is not.

use crate::geometry::{PxPoint, PxRect};
use crate::{CaptureBackend, CaptureError, MonitorFrame, MonitorInfo, WindowInfo};

/// Captures the real desktop.
#[derive(Debug, Clone, Copy, Default)]
pub struct WindowsBackend;

impl WindowsBackend {
    /// Creates the backend, warning if the calling thread is not per-monitor DPI aware.
    pub fn new() -> Self {
        if !ffi::is_per_monitor_dpi_aware() {
            tracing::warn!(
                "thread is not per-monitor DPI aware; capture coordinates will be wrong on scaled monitors"
            );
        }
        Self
    }
}

fn err(e: impl std::fmt::Display) -> CaptureError {
    CaptureError::Backend(e.to_string())
}

fn monitor_info(index: usize, m: &xcap::Monitor) -> Result<MonitorInfo, xcap::XCapError> {
    let name = m
        .friendly_name()
        .ok()
        .filter(|n| !n.trim().is_empty())
        .map_or_else(|| m.name(), Ok)?;
    Ok(MonitorInfo {
        id: m.id()?,
        index,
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
            .enumerate()
            .map(|(i, m)| monitor_info(i, m).map_err(err))
            .collect()
    }

    fn capture_monitors(&self) -> Result<Vec<Result<MonitorFrame, CaptureError>>, CaptureError> {
        // xcap's monitor handles are not `Send`, so monitors are grabbed one after another.
        Ok(xcap::Monitor::all()
            .map_err(err)?
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let monitor = monitor_info(i, m).map_err(err)?;
                let image = m.capture_image().map_err(err)?;
                Ok(MonitorFrame { monitor, image })
            })
            .collect())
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

/// Brings this process's top-level window titled `window_title` to the foreground, working around
/// the foreground lock that applies when the app is not the one the user last interacted with
/// (for example after a delayed capture). Returns whether Windows accepted the request.
pub fn bring_to_front(window_title: &str) -> bool {
    ffi::bring_to_front(window_title)
}

/// First Windows build (10 version 2004) where `WDA_EXCLUDEFROMCAPTURE` removes a window from
/// captures; older builds treat it like `WDA_MONITOR` and show a black box instead.
const EXCLUDE_FROM_CAPTURE_BUILD: u32 = 19041;

/// Whether this Windows can leave a window out of screen captures.
pub fn supports_capture_exclusion() -> bool {
    ffi::os_build().is_some_and(|b| b >= EXCLUDE_FROM_CAPTURE_BUILD)
}

/// Leaves the top-level window `hwnd` (one of this process's) out of screen captures while
/// `exclude` is true, and restores normal capture when it is false. Meant to be switched on only
/// around a capture, so screen sharing and other tools still see the window otherwise.
/// Returns false when unsupported (see [`supports_capture_exclusion`]) or when the call fails.
pub fn exclude_from_capture(hwnd: isize, exclude: bool) -> bool {
    if exclude && !supports_capture_exclusion() {
        return false;
    }
    ffi::set_capture_exclusion(hwnd, exclude)
}

#[allow(unsafe_code)]
mod ffi {
    use std::ptr;

    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::System::Threading::{
        AttachThreadInput, GetCurrentProcessId, GetCurrentThreadId,
    };
    use windows_sys::Win32::UI::HiDpi::{
        DPI_AWARENESS_PER_MONITOR_AWARE, GetAwarenessFromDpiAwarenessContext,
        GetThreadDpiAwarenessContext,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, FindWindowW, GetCursorPos, GetForegroundWindow, GetWindowThreadProcessId,
        SetForegroundWindow, SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_NONE,
    };

    pub fn set_capture_exclusion(hwnd: isize, exclude: bool) -> bool {
        if hwnd == 0 {
            return false;
        }
        let affinity = if exclude {
            WDA_EXCLUDEFROMCAPTURE
        } else {
            WDA_NONE
        };
        // SAFETY: SetWindowDisplayAffinity only reads the handle; an invalid one makes it fail
        // with FALSE rather than misbehave.
        unsafe { SetWindowDisplayAffinity(hwnd as _, affinity) != 0 }
    }

    /// The real Windows build number (`RtlGetVersion` is not subject to manifest-based version
    /// lies, unlike `GetVersionEx`).
    pub fn os_build() -> Option<u32> {
        use windows_sys::Wdk::System::SystemServices::RtlGetVersion;
        use windows_sys::Win32::System::SystemInformation::OSVERSIONINFOW;
        // SAFETY: an all-zero OSVERSIONINFOW is valid; its size field is set before the call,
        // which only writes into the struct.
        let mut info: OSVERSIONINFOW = unsafe { std::mem::zeroed() };
        info.dwOSVersionInfoSize = u32::try_from(std::mem::size_of::<OSVERSIONINFOW>()).ok()?;
        // SAFETY: `info` is a valid, correctly sized OSVERSIONINFOW for the duration of the call.
        let status = unsafe { RtlGetVersion(&raw mut info) };
        (status == 0).then_some(info.dwBuildNumber)
    }

    use crate::geometry::PxPoint;

    /// The cursor position in physical virtual-desktop pixels. Requires per-monitor DPI awareness
    /// (see the module docs); otherwise Windows returns scaled coordinates.
    pub(super) fn cursor_position() -> Option<PxPoint> {
        let mut p = POINT { x: 0, y: 0 };
        // SAFETY: `p` is a valid, writable POINT for the duration of the call.
        let ok = unsafe { GetCursorPos(&raw mut p) };
        (ok != 0).then_some(PxPoint::new(p.x, p.y))
    }

    /// True when the calling thread is per-monitor DPI aware (v1 or v2).
    pub(super) fn is_per_monitor_dpi_aware() -> bool {
        // SAFETY: both calls take and return plain values; the context is a pseudo-handle that
        // needs no release.
        let awareness =
            unsafe { GetAwarenessFromDpiAwarenessContext(GetThreadDpiAwarenessContext()) };
        awareness == DPI_AWARENESS_PER_MONITOR_AWARE
    }

    pub(super) fn bring_to_front(title: &str) -> bool {
        let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: `wide` is a NUL-terminated UTF-16 string that outlives the call; a null class
        // name matches any class.
        let hwnd = unsafe { FindWindowW(ptr::null(), wide.as_ptr()) };
        if hwnd.is_null() {
            return false;
        }
        let mut pid = 0u32;
        // SAFETY: `hwnd` came from FindWindowW (a stale handle only makes the call fail) and
        // `pid` is a valid, writable u32.
        unsafe { GetWindowThreadProcessId(hwnd, &raw mut pid) };
        // SAFETY: no arguments.
        if pid != unsafe { GetCurrentProcessId() } {
            return false; // Someone else's window with the same title: leave it alone.
        }
        // SAFETY: plain calls on window handles and thread ids; a null or stale handle makes
        // them fail harmlessly. Input queues are detached again before returning.
        unsafe {
            let fg = GetForegroundWindow();
            let fg_thread = if fg.is_null() {
                0
            } else {
                GetWindowThreadProcessId(fg, ptr::null_mut())
            };
            let me = GetCurrentThreadId();
            let attached =
                fg_thread != 0 && fg_thread != me && AttachThreadInput(me, fg_thread, 1) != 0;
            BringWindowToTop(hwnd);
            let ok = SetForegroundWindow(hwnd) != 0;
            if attached {
                AttachThreadInput(me, fg_thread, 0);
            }
            ok
        }
    }
}

#[cfg(test)]
mod affinity_tests {
    #[test]
    fn os_build_is_readable() {
        // Every supported Windows reports a build number; this dev machine is Windows 11.
        assert!(super::ffi::os_build().is_some_and(|b| b > 10_000));
    }

    #[test]
    fn a_null_window_is_never_excluded() {
        assert!(!super::exclude_from_capture(0, true));
        assert!(!super::exclude_from_capture(0, false));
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
