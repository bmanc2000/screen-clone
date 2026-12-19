//! Screen Clone desktop app: tray icon, global hotkeys, the capture overlay and the editor.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod capture;
mod editor;
mod hotkeys;
mod output;
mod overlay;
mod theme;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use eframe::egui;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use sc_capture::{CaptureBackend, PxRect, RgbaImage, Snapshot};
use sc_render::FontBook;
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use editor::Editor;
use hotkeys::Action;
use overlay::state::Tool;
use overlay::{Outcome, Overlay};

/// xcap logs an error for every elevated window whose process it cannot open, which is expected;
/// its real failures reach us as `Result`s, so its own logging is off.
const DEFAULT_LOG_FILTER: &str = "info,xcap=off";

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| DEFAULT_LOG_FILTER.into()),
        )
        .init();

    let args = Args::parse(std::env::args().skip(1))?;
    // `--open` is read before the window exists, so the editor starts with it.
    let open = match &args.open {
        Some(path) => Some((
            image::open(path)
                .with_context(|| format!("opening {}", path.display()))?
                .to_rgba8(),
            path.file_stem()
                .map_or_else(|| "image".to_owned(), |s| s.to_string_lossy().into_owned()),
        )),
        None => None,
    };

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Screen Clone")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([900.0, 600.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Screen Clone",
        options,
        Box::new(move |cc| {
            let mut app = App::new(&cc.egui_ctx)?;
            if let Some((image, name)) = open {
                app.editor.open(&cc.egui_ctx, image, name);
            }
            // `screen-clone --capture` opens the overlay straight away, like pressing the hotkey.
            if args.capture {
                app.open_overlay();
            }
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| anyhow::anyhow!("{e}"))
}

/// Command-line options.
#[derive(Debug, Default, PartialEq)]
struct Args {
    /// `--capture`: start a capture straight away.
    capture: bool,
    /// `--open <image>`: open an image in the editor.
    open: Option<PathBuf>,
}

impl Args {
    fn parse(mut args: impl Iterator<Item = String>) -> Result<Self> {
        let mut out = Self::default();
        while let Some(a) = args.next() {
            match a.as_str() {
                "--capture" => out.capture = true,
                "--open" => {
                    out.open = Some(args.next().context("--open needs an image path")?.into());
                }
                other => anyhow::bail!(
                    "unknown argument {other:?}; usage: screen-clone [--capture] [--open <image>]"
                ),
            }
        }
        Ok(out)
    }
}

#[cfg(windows)]
fn backend() -> Box<dyn CaptureBackend> {
    Box::new(sc_capture::WindowsBackend::new())
}

/// Off Windows there is no real backend yet; a grey fake keeps the app runnable for UI work.
#[cfg(not(windows))]
fn backend() -> Box<dyn CaptureBackend> {
    Box::new(sc_capture::FakeBackend::new().with_monitor(
        PxRect::new(0, 0, 1280, 800),
        1.0,
        [96, 96, 96, 255],
    ))
}

struct App {
    // Kept alive for the life of the app: dropping them unregisters the hotkeys and tray icon.
    _hotkeys: GlobalHotKeyManager,
    _tray: TrayIcon,
    quit_id: tray_icon::menu::MenuId,
    /// Tray item that cancels a pending delayed capture; enabled only while one is pending.
    cancel_delay_item: MenuItem,
    /// Tray item that brings the editor window back.
    show_editor_item: MenuItem,
    hotkey_events: Receiver<GlobalHotKeyEvent>,
    menu_events: Receiver<MenuEvent>,
    registered: Vec<(Action, Result<(), String>)>,
    backend: Box<dyn CaptureBackend>,
    overlay: Option<Overlay>,
    /// Incremented per overlay so each gets fresh viewport ids.
    session: u64,
    /// When the toolbar's delay button was used: when to freeze the screen again.
    delayed_capture: Option<Instant>,
    /// Overlay choices remembered between captures.
    tool: Tool,
    include_cursor: bool,
    last_region: Option<PxRect>,
    /// The single worker that copies and saves images, and its one-line results.
    saver: Sender<output::Job>,
    saved_rx: Receiver<output::Done>,
    status: Option<String>,
    editor: Editor,
    /// Set by Quit in the tray; until then closing the window only hides it.
    quitting: bool,
    /// The editor was hidden for a capture started from it; show it again if that is cancelled.
    restore_editor: bool,
    /// The editor window's handle, refreshed every frame.
    hwnd: Option<isize>,
    /// The window excluded from captures until the pending snapshot is taken.
    excluded: Option<isize>,
    /// Automatic exports of replaced documents, kept until written.
    pending: output::PendingExports,
    /// The theme preference last written to the settings file.
    saved_theme: egui::ThemePreference,
    /// A Save as dialog is open (on its own thread).
    dialog_open: Arc<AtomicBool>,
}

impl std::fmt::Debug for App {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("App")
            .field("status", &self.status)
            .field("overlay", &self.overlay)
            .finish_non_exhaustive()
    }
}

impl App {
    fn new(ctx: &egui::Context) -> Result<Self> {
        // Hotkey and tray events arrive on the OS message loop, outside egui's input. Forward them
        // to channels and wake egui, so the app idles at zero CPU and still reacts when hidden.
        let (hotkey_tx, hotkey_events) = channel();
        let wake = ctx.clone();
        GlobalHotKeyEvent::set_event_handler(Some(move |e| {
            let _ = hotkey_tx.send(e);
            wake.request_repaint();
        }));
        let (menu_tx, menu_events) = channel();
        let wake = ctx.clone();
        MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |e| {
            let _ = menu_tx.send(e);
            wake.request_repaint();
        })));

        let manager = GlobalHotKeyManager::new().context("creating the hotkey manager")?;
        let registered = Action::ALL
            .into_iter()
            .map(|a| {
                let r = manager.register(a.default_hotkey()).map_err(|e| e.to_string());
                match &r {
                    Ok(()) => tracing::info!(action = a.label(), hotkey = %a.default_hotkey(), "hotkey registered"),
                    Err(e) => tracing::warn!(action = a.label(), error = %e, "hotkey already taken"),
                }
                (a, r)
            })
            .collect();

        let show_editor_item = MenuItem::new("Show editor", true, None);
        let cancel_delay_item = MenuItem::new("Cancel delayed capture", false, None);
        let quit = MenuItem::new("Quit Screen Clone", true, None);
        let menu = Menu::new();
        menu.append(&show_editor_item)
            .and_then(|()| menu.append(&cancel_delay_item))
            .and_then(|()| menu.append(&quit))
            .context("building the tray menu")?;
        let tray = TrayIconBuilder::new()
            .with_tooltip("Screen Clone")
            .with_icon(tray_icon_image()?)
            .with_menu(Box::new(menu))
            .build()
            .context("creating the tray icon")?;

        theme::install(ctx);
        let saved_theme = theme::load_preference().unwrap_or(egui::ThemePreference::System);
        ctx.set_theme(saved_theme);
        let fonts = FontBook::system();
        {
            // Read the default annotation font now, off the UI thread.
            let fonts = fonts.clone();
            let _ = std::thread::Builder::new()
                .name("font-preload".into())
                .spawn(move || fonts.preload(&sc_core::Style::default().font_family));
        }
        let (saved_tx, saved_rx) = channel();
        let wake = ctx.clone();
        let saver = output::spawn_saver(fonts.clone(), move |msg| {
            let _ = saved_tx.send(msg);
            wake.request_repaint();
        });
        Ok(Self {
            _hotkeys: manager,
            _tray: tray,
            quit_id: quit.id().clone(),
            cancel_delay_item,
            show_editor_item,
            hotkey_events,
            menu_events,
            registered,
            backend: backend(),
            overlay: None,
            session: 0,
            delayed_capture: None,
            tool: Tool::default(),
            include_cursor: false,
            last_region: None,
            saver,
            saved_rx,
            status: None,
            editor: Editor::new(fonts),
            quitting: false,
            restore_editor: false,
            hwnd: None,
            excluded: None,
            pending: output::PendingExports::default(),
            saved_theme,
            dialog_open: Arc::default(),
        })
    }

    fn snapshot(&self) -> Option<Snapshot> {
        let started = Instant::now();
        match self.backend.snapshot() {
            Ok(s) => {
                tracing::info!(
                    monitors = s.frames().len(),
                    windows = s.windows().len(),
                    ms = started.elapsed().as_millis(),
                    "screen frozen"
                );
                Some(s)
            }
            Err(e) => {
                tracing::error!(error = %e, "capture failed");
                None
            }
        }
    }

    fn on_action(&mut self, ctx: &egui::Context, action: Action) {
        tracing::info!(action = action.label(), "hotkey pressed");
        if self.overlay.is_some() {
            tracing::debug!("overlay already open; ignoring hotkey");
            return;
        }
        match action {
            Action::Capture => self.open_overlay(),
            Action::RepeatLastRegion => match self.last_region {
                Some(r) => {
                    if let Some(s) = self.snapshot() {
                        self.finish(ctx, &s, r, self.include_cursor);
                    }
                }
                None => self.set_status("No region captured yet"),
            },
            Action::CaptureActiveWindow => {
                if let Some(s) = self.snapshot() {
                    match s.focused_window().map(|w| w.rect) {
                        Some(r) => self.finish(ctx, &s, r, self.include_cursor),
                        None => self.set_status("No active window to capture"),
                    }
                }
            }
            Action::OpenLibrary => {
                tracing::info!("the library arrives in milestone M3");
                self.set_status("The library arrives in milestone M3");
            }
        }
    }

    fn open_overlay(&mut self) {
        self.delayed_capture = None;
        self.cancel_delay_item.set_enabled(false);
        if let Some(s) = self.snapshot() {
            self.session += 1;
            self.overlay = Some(Overlay::new(
                s,
                self.tool,
                self.include_cursor,
                self.session,
            ));
        }
    }

    /// Renders the region, saves and copies it on the worker thread, and opens it in the editor.
    fn finish(
        &mut self,
        ctx: &egui::Context,
        snapshot: &Snapshot,
        rect: PxRect,
        include_cursor: bool,
    ) {
        self.restore_editor = false;
        let Some(img) = capture::render(snapshot, &rect, include_cursor) else {
            self.set_status("That region is off screen");
            return;
        };
        self.last_region = Some(rect);
        let taken = output::local_time(snapshot.taken_at());
        let name = output::file_stem(&taken);
        self.send(output::Job::Capture(output::SaveJob {
            image: img.clone(),
            taken,
        }));
        self.open_in_editor(ctx, img, name);
    }

    fn open_in_editor(&mut self, ctx: &egui::Context, img: RgbaImage, name: String) {
        // Until the M3 library keeps documents, unsaved annotations would be lost when a new
        // capture replaces them: export them first (as `<name>_edited.png`, like Ctrl+E).
        // The export stays in memory until it is written; a failure is offered for retry.
        if let Some(e) = self.editor.take_unsaved() {
            tracing::info!(name = %e.name, "exporting unsaved edits before opening a new capture");
            self.pending.track(e.clone());
            self.send(output::Job::QuickExport(e));
        }
        self.editor.open(ctx, img, name);
        show_window(ctx);
    }

    fn send(&mut self, job: output::Job) {
        if self.saver.send(job).is_err() {
            tracing::error!("the output thread has stopped");
            self.set_status("Saving is unavailable; see the log");
        }
    }

    fn set_status(&mut self, msg: &str) {
        self.status = Some(msg.to_owned());
        self.editor.set_status(msg);
    }

    fn on_editor_action(&mut self, ctx: &egui::Context, action: editor::Action) {
        match action {
            editor::Action::NewCapture => {
                if self.overlay.is_some() || self.delayed_capture.is_some() {
                    return;
                }
                // Keep the editor out of the capture: preferably by asking Windows to exclude it
                // just for this snapshot (it stays visible, and screen sharing sees it the rest
                // of the time); otherwise hide it. Either way the freeze waits for the change
                // to reach the screen.
                let delay = if let Some(h) = self.hwnd
                    && sc_capture::exclude_from_capture(h, true)
                {
                    self.excluded = Some(h);
                    EXCLUDE_BEFORE_CAPTURE
                } else {
                    self.restore_editor = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                    HIDE_BEFORE_CAPTURE
                };
                self.delayed_capture = Some(Instant::now() + delay);
                ctx.request_repaint_after(delay);
            }
            editor::Action::OpenLibrary => self.set_status("The library arrives in milestone M3"),
            editor::Action::Copy => {
                if let Some(e) = self.editor.export() {
                    self.send(output::Job::Copy(e));
                }
            }
            editor::Action::RetryExports => {
                for e in self.pending.retry() {
                    self.send(output::Job::QuickExport(e));
                }
                self.editor.set_alert(None);
            }
            editor::Action::QuickExport => {
                if let Some(e) = self.editor.export() {
                    self.send(output::Job::QuickExport(e));
                }
            }
            editor::Action::SaveAs => {
                if let Some(e) = self.editor.export() {
                    self.save_as_dialog(e);
                }
            }
        }
    }

    /// Asks for a file name on a separate thread (the dialog blocks), then queues the save.
    fn save_as_dialog(&mut self, export: editor::Export) {
        if self.dialog_open.swap(true, Ordering::SeqCst) {
            return;
        }
        let saver = self.saver.clone();
        let open = Arc::clone(&self.dialog_open);
        let spawned = std::thread::Builder::new()
            .name("save-as-dialog".into())
            .spawn(move || {
                let mut dialog = rfd::FileDialog::new()
                    .set_title("Save image as")
                    .set_file_name(format!("{}.png", export.name));
                if let Ok(dir) = output::library_dir() {
                    dialog = dialog.set_directory(dir);
                }
                for f in sc_render::ExportFormat::ALL {
                    let exts: &[&str] = match f {
                        sc_render::ExportFormat::Jpeg(_) => &["jpg", "jpeg"],
                        _ => &[f.extension()],
                    };
                    dialog = dialog.add_filter(f.label(), exts);
                }
                let picked = dialog.save_file();
                open.store(false, Ordering::SeqCst);
                if let Some(mut path) = picked {
                    if path.extension().is_none() {
                        path.set_extension("png");
                    }
                    let _ = saver.send(output::Job::SaveAs { export, path });
                }
            });
        if let Err(e) = spawned {
            self.dialog_open.store(false, Ordering::SeqCst);
            tracing::error!(error = %e, "could not open the Save as dialog");
        }
    }

    /// Lets captures see the editor window again after an excluded snapshot.
    fn end_capture_exclusion(&mut self) {
        if let Some(h) = self.excluded.take()
            && !sc_capture::exclude_from_capture(h, false)
        {
            tracing::warn!("could not restore the editor window's capture affinity");
        }
    }

    fn cancel_delayed_capture(&mut self) {
        self.end_capture_exclusion();
        if self.delayed_capture.take().is_some() {
            tracing::info!("delayed capture cancelled");
            self.set_status("Delayed capture cancelled");
        }
        self.cancel_delay_item.set_enabled(false);
    }

    fn poll_overlay(&mut self, ctx: &egui::Context) {
        let Some(outcome) = self.overlay.as_ref().and_then(Overlay::outcome) else {
            return;
        };
        let overlay = self.overlay.take().expect("checked above");
        self.tool = overlay.tool();
        self.include_cursor = overlay.include_cursor();
        match outcome {
            Outcome::Accept(rect) => {
                self.finish(ctx, overlay.snapshot(), rect, self.include_cursor);
            }
            Outcome::Cancel => {
                tracing::info!("capture cancelled");
                if std::mem::take(&mut self.restore_editor) {
                    show_window(ctx);
                }
            }
            Outcome::Retake { delay } => {
                tracing::info!(secs = delay.as_secs(), "delayed capture");
                self.delayed_capture = Some(Instant::now() + delay);
                self.cancel_delay_item.set_enabled(true);
                ctx.request_repaint_after(delay);
            }
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        while let Ok(event) = self.hotkey_events.try_recv() {
            if event.state == HotKeyState::Pressed
                && let Some(action) = Action::from_hotkey_id(event.id)
            {
                self.on_action(ctx, action);
            }
        }
        while let Ok(event) = self.menu_events.try_recv() {
            if event.id == self.quit_id {
                self.quitting = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            } else if event.id == *self.show_editor_item.id() {
                show_window(ctx);
            } else if event.id == *self.cancel_delay_item.id() {
                self.cancel_delayed_capture();
            }
        }
        while let Ok(done) = self.saved_rx.try_recv() {
            self.set_status(&done.message);
            if self.pending.finished(&done) {
                tracing::error!("an automatic export of earlier edits failed; kept for retry");
                let failed = self.pending.failed_count();
                self.editor.set_alert(Some(format!(
                    "Edits to {failed} earlier capture(s) could not be saved. {}",
                    done.message
                )));
            } else if self.pending.failed_count() == 0 {
                self.editor.set_alert(None);
            }
            if let Some((generation, doc)) = done.saved {
                self.editor.mark_saved(generation, doc);
            }
        }
        // Closing the window hides it to the tray; Quit in the tray menu really quits.
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }
        if let Some(at) = self.delayed_capture {
            let now = Instant::now();
            if now >= at {
                self.cancel_delay_item.set_enabled(false);
                self.open_overlay();
                self.end_capture_exclusion();
                if self.overlay.is_none() && std::mem::take(&mut self.restore_editor) {
                    show_window(ctx);
                }
            } else {
                ctx.request_repaint_after(at - now);
            }
        }
        self.poll_overlay(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.hwnd = window_handle(frame);
        let pref = ui.ctx().options(|o| o.theme_preference);
        if pref != self.saved_theme {
            self.saved_theme = pref;
            theme::save_preference(pref);
        }
        let mut cancel_delay = false;
        let Self {
            editor,
            registered,
            delayed_capture,
            status,
            ..
        } = self;
        let actions = editor.show(ui, |ui| {
            ui.heading("Screen Clone is running");
            ui.add_space(8.0);
            ui.label("Capture with a hotkey, then annotate here.");
            ui.add_space(12.0);
            for (action, result) in registered.iter() {
                let state = match result {
                    Ok(()) => action.default_hotkey().to_string(),
                    Err(e) => format!("unavailable: {e}"),
                };
                ui.label(format!("{}: {state}", action.label()));
            }
            if let Some(at) = delayed_capture {
                let left = at.saturating_duration_since(Instant::now());
                ui.add_space(8.0);
                ui.label(format!("Capturing in {:.0} s…", left.as_secs_f32().ceil()));
                cancel_delay = ui.button("Cancel").clicked();
                ui.ctx().request_repaint_after(Duration::from_millis(250));
            }
            if let Some(s) = status {
                ui.add_space(12.0);
                ui.label(s.as_str());
            }
        });
        let ctx = ui.ctx().clone();
        for a in actions {
            self.on_editor_action(&ctx, a);
        }
        if cancel_delay {
            self.cancel_delayed_capture();
        }
        if let Some(overlay) = &mut self.overlay {
            overlay.show(&ctx);
        }
        // An outcome reached inside the overlay this frame is handled on the next pass.
        if self.overlay.as_ref().is_some_and(|o| o.outcome().is_some()) {
            ctx.request_repaint();
        }
    }
}

/// How long the editor is given to disappear before a capture started from it freezes the screen.
const HIDE_BEFORE_CAPTURE: Duration = Duration::from_millis(250);

/// How long Windows is given to apply the capture exclusion before the screen is frozen.
const EXCLUDE_BEFORE_CAPTURE: Duration = Duration::from_millis(60);

/// The editor window's Win32 handle.
fn window_handle(frame: &eframe::Frame) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
    match frame.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => Some(h.hwnd.get()),
        _ => None,
    }
}

/// Shows, restores and focuses the main (editor) window.
fn show_window(ctx: &egui::Context) {
    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
}

/// A 32 px rounded violet square in the accent colour, until there is a real icon.
fn tray_icon_image() -> Result<Icon> {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Args> {
        Args::parse(args.iter().map(|s| (*s).to_owned()))
    }

    #[test]
    fn parses_arguments() {
        assert_eq!(parse(&[]).unwrap(), Args::default());
        let a = parse(&["--capture", "--open", "x.png"]).unwrap();
        assert!(a.capture);
        assert_eq!(a.open, Some(PathBuf::from("x.png")));
        assert!(parse(&["--open"]).is_err());
        assert!(parse(&["--bogus"]).is_err());
    }
}
