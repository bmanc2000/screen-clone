//! Windowing and shell helpers: the library viewport, the library index, Explorer and the tray icon.

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context as _, Result};
use eframe::egui;
use sc_library::Library;
use tray_icon::Icon;

use crate::output;

pub(super) fn library_viewport() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("screen-clone-library")
}

/// Opens the library index, starts the watcher, and on a background thread removes stale
/// leftovers of interrupted saves, catches up with the folder and purges old trash. Failures are logged; the app works without a library.
pub(super) fn open_library(
    ctx: &egui::Context,
) -> (Option<Arc<Library>>, Option<sc_library::Watcher>) {
    let opened = output::library_dir().and_then(|dir| {
        let db = output::library_db()?;
        Library::open(&dir, &db)
            .with_context(|| format!("opening the library index {}", db.display()))
    });
    let lib = match opened {
        Ok(l) => Arc::new(l),
        Err(e) => {
            tracing::error!(error = format!("{e:#}"), "the library is unavailable");
            return (None, None);
        }
    };
    let wake = ctx.clone();
    let watcher =
        sc_library::watch::watch(Arc::clone(&lib), sc_library::watch::DEBOUNCE, move || {
            wake.request_repaint();
        })
        .inspect_err(|e| tracing::error!(error = %e, "could not watch the library folder"))
        .ok();
    let bg = Arc::clone(&lib);
    let wake = ctx.clone();
    let spawned = std::thread::Builder::new()
        .name("library-sync".into())
        .spawn(move || {
            bg.clean_leftovers();
            if let Err(e) = bg.sync() {
                tracing::error!(error = %e, "library sync failed");
            }
            if let Err(e) = bg.purge_trash(std::time::SystemTime::now()) {
                tracing::error!(error = %e, "purging the trash failed");
            }
            wake.request_repaint();
        });
    if let Err(e) = spawned {
        tracing::error!(error = %e, "could not start the library sync");
    }
    (Some(lib), watcher)
}

/// Opens Explorer with `path` selected.
pub(super) fn show_in_explorer(path: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        // `explorer /select,"<path>"`: the quotes must reach Explorer as written, so the
        // argument is passed raw. Windows paths cannot contain a double quote.
        let spawned = std::process::Command::new("explorer")
            .raw_arg(format!("/select,\"{}\"", path.display()))
            .spawn();
        if let Err(e) = spawned {
            tracing::error!(error = %e, "could not open Explorer");
        }
    }
    #[cfg(not(windows))]
    tracing::info!(path = %path.display(), "show in folder is only available on Windows");
}

/// The editor window's Win32 handle.
pub(super) fn window_handle(frame: &eframe::Frame) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
    match frame.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => Some(h.hwnd.get()),
        _ => None,
    }
}

/// Shows, restores and focuses the main (editor) window.
pub(super) fn show_window(ctx: &egui::Context) {
    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
}

/// A 32 px rounded violet square in the accent colour, until there is a real icon.
pub(super) fn tray_icon_image() -> Result<Icon> {
    const N: u32 = 32;
    let mut rgba = Vec::with_capacity((N * N * 4) as usize);
    for y in 0..N {
        for x in 0..N {
            let corner = !(4..N - 4).contains(&x) && !(4..N - 4).contains(&y);
            rgba.extend_from_slice(if corner {
                &[0, 0, 0, 0]
            } else {
                &[0x8B, 0x6C, 0xFF, 0xFF]
            });
        }
    }
    Icon::from_rgba(rgba, N, N).context("building the tray icon image")
}
