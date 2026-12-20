//! Screen Clone desktop app: tray icon, global hotkeys, the capture overlay, the editor and the
//! library window.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod capture;
mod editor;
mod hotkeys;
mod library_window;
mod output;
mod overlay;
mod theme;
mod thumbs;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use eframe::egui;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use sc_capture::{CaptureBackend, PxRect, Snapshot};
use sc_library::Library;
use sc_render::FontBook;
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use editor::Editor;
use hotkeys::Action;
use library_window::{LibraryAction, LibraryWindow};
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
    // `--open` is read before the window exists, so the editor starts with it: a `.scln` opens
    // with its annotations and saves back to itself; an image opens as a new document.
    let open = match &args.open {
        Some(path) => Some(open_file(path)?),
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
            if let Some(opened) = open {
                app.editor.open_contents(
                    &cc.egui_ctx,
                    opened.contents,
                    opened.path,
                    opened.version,
                    opened.name,
                );
            }
            // `screen-clone --capture` opens the overlay straight away, like pressing the hotkey.
            if args.capture {
                app.open_overlay(&cc.egui_ctx);
            }
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| anyhow::anyhow!("{e}"))
}

/// Reads a `.scln` document or an image for `--open`. A relative `path` is made absolute
/// first, so it matches the library's paths (the filmstrip, the trash, saves).
fn open_file(path: &Path) -> Result<output::Opened> {
    let path = &std::path::absolute(path)
        .with_context(|| format!("finding the full path of {}", path.display()))?;
    let name = output::stem_of(path);
    let is_scln = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(sc_format::EXTENSION));
    if is_scln {
        let (contents, version) = sc_format::read_versioned(path)
            .with_context(|| format!("opening {}", path.display()))?;
        return Ok(output::Opened {
            contents,
            path: Some(path.clone()),
            version: Some(version),
            name,
            save_failed: false,
        });
    }
    let image = image::open(path)
        .with_context(|| format!("opening {}", path.display()))?
        .to_rgba8();
    let doc = sc_core::Document::new(sc_core::Size::new(image.width(), image.height()));
    let contents = sc_format::Contents::new(doc, image).context("reading the image")?;
    Ok(output::Opened {
        contents,
        path: None,
        version: None,
        name,
        save_failed: false,
    })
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
    open_library_item: MenuItem,
    hotkey_events: Receiver<GlobalHotKeyEvent>,
    menu_events: Receiver<MenuEvent>,
    registered: Vec<(Action, Result<(), String>)>,
    backend: Box<dyn CaptureBackend>,
    overlay: Option<Overlay>,
    /// Incremented per overlay so each gets fresh viewport ids.
    session: u64,
    /// The id of the last capture sent to the worker; see [`output::CaptureJob::id`].
    capture_id: u64,
    /// When the toolbar's delay button was used: when to freeze the screen again.
    delayed_capture: Option<Instant>,
    /// Overlay choices remembered between captures.
    tool: Tool,
    include_cursor: bool,
    last_region: Option<PxRect>,
    /// The single worker that copies and saves images, and its one-line results.
    saver: output::Saver,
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
    /// Automatic saves of replaced documents, kept until written.
    pending: output::PendingSaves,
    /// The library index, if it could be opened, and the watcher keeping it current.
    library: Option<Arc<Library>>,
    _watcher: Option<sc_library::Watcher>,
    library_window: LibraryWindow,
    thumbs: thumbs::Thumbnails,
    /// The library revision the filmstrip was last filled from.
    recent_revision: u64,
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
    #[allow(clippy::too_many_lines)] // builds every part of the app once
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
        let open_library_item = MenuItem::new("Open library", true, None);
        let cancel_delay_item = MenuItem::new("Cancel delayed capture", false, None);
        let quit = MenuItem::new("Quit Screen Clone", true, None);
        let menu = Menu::new();
        menu.append(&show_editor_item)
            .and_then(|()| menu.append(&open_library_item))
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
        let (library, watcher) = open_library(ctx);
        let worker = output::Worker::new(
            fonts.clone(),
            true,
            library.as_ref().map(|l| l.root().to_path_buf()),
            library.clone(),
        );
        let (saved_tx, saved_rx) = channel();
        let wake = ctx.clone();
        let saver = output::spawn_saver(worker, move |msg| {
            let _ = saved_tx.send(msg);
            wake.request_repaint();
        });
        let thumbs = thumbs::Thumbnails::new(ctx);
        let mut editor = Editor::new(fonts);
        editor.set_thumbnails(thumbs.clone());
        Ok(Self {
            _hotkeys: manager,
            _tray: tray,
            quit_id: quit.id().clone(),
            cancel_delay_item,
            show_editor_item,
            open_library_item,
            hotkey_events,
            menu_events,
            registered,
            backend: backend(),
            overlay: None,
            session: 0,
            capture_id: 0,
            delayed_capture: None,
            tool: Tool::default(),
            include_cursor: false,
            last_region: None,
            saver,
            saved_rx,
            status: None,
            editor,
            quitting: false,
            restore_editor: false,
            hwnd: None,
            excluded: None,
            pending: output::PendingSaves::default(),
            library,
            _watcher: watcher,
            library_window: LibraryWindow::default(),
            thumbs,
            recent_revision: 0,
            saved_theme,
            dialog_open: Arc::default(),
        })
    }

    /// Freezes the screen for a capture, unless unwritten saves already hold too much memory
    /// (see [`output::PendingSaves::is_full`]): then the capture is refused and the editor
    /// shows why, so nothing already captured is ever dropped.
    fn snapshot(&mut self, ctx: &egui::Context) -> Option<Snapshot> {
        if let Some(why) = self.pending.refusal() {
            tracing::error!(
                failed = self.pending.failed_count(),
                bytes = self.pending.unsaved_bytes(),
                "capture refused: too many unsaved captures in memory"
            );
            self.editor.set_alert(Some(why.clone()));
            self.set_status(&why);
            show_window(ctx);
            return None;
        }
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
            Action::Capture => self.open_overlay(ctx),
            Action::RepeatLastRegion => match self.last_region {
                Some(r) => {
                    if let Some(s) = self.snapshot(ctx) {
                        self.finish(ctx, &s, r, self.include_cursor);
                    }
                }
                None => self.set_status("No region captured yet"),
            },
            Action::CaptureActiveWindow => {
                if let Some(s) = self.snapshot(ctx) {
                    match s.focused_window().map(|w| w.rect) {
                        Some(r) => self.finish(ctx, &s, r, self.include_cursor),
                        None => self.set_status("No active window to capture"),
                    }
                }
            }
            Action::OpenLibrary => self.show_library(ctx),
        }
    }

    fn open_overlay(&mut self, ctx: &egui::Context) {
        self.delayed_capture = None;
        self.cancel_delay_item.set_enabled(false);
        if let Some(s) = self.snapshot(ctx) {
            self.session += 1;
            self.overlay = Some(Overlay::new(
                s,
                self.tool,
                self.include_cursor,
                self.session,
            ));
        }
    }

    /// Renders the region and hands it to the worker, which copies it, saves it as a `.scln`
    /// in the library and indexes it; the editor opens it when that is done (see
    /// [`App::open_in_editor`]), so a crash after this point never loses the capture.
    fn finish(
        &mut self,
        _ctx: &egui::Context,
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
        let mut doc = sc_core::Document::new(sc_core::Size::new(img.width(), img.height()));
        doc.metadata = capture::metadata(snapshot, &rect);
        let stem = output::file_stem(&output::local_time(snapshot.taken_at()));
        self.set_status("Saving the capture…");
        // Until the worker reports back, the capture counts against the memory cap.
        self.capture_id += 1;
        let id = self.capture_id;
        let bytes = u64::try_from(img.as_raw().len()).unwrap_or(u64::MAX);
        if self.try_send(output::Job::Capture(output::CaptureJob {
            id,
            image: img,
            doc,
            stem,
        })) {
            self.pending.track_capture(id, bytes);
        }
    }

    /// Opens a document in the editor. Unsaved edits to the one it replaces are saved into
    /// that document's file first; the save stays in memory until it is written, and a failure
    /// is offered for retry. A capture that could not be written is kept for retry too.
    fn open_in_editor(&mut self, ctx: &egui::Context, opened: output::Opened) {
        if let Some(save) = switch_document(&mut self.editor, &mut self.pending, ctx, opened) {
            self.send_save(save);
        }
        if self.pending.failed_count() > 0 {
            self.editor.set_alert(Some(format!(
                "{} capture(s) or earlier edits could not be saved.",
                self.pending.failed_count()
            )));
        }
        show_window(ctx);
    }

    /// Opens the library file `path` in the editor (unless it is already open).
    fn open_capture(&mut self, path: PathBuf) {
        if !self
            .editor
            .path()
            .is_some_and(|p| sc_library::same_path(p, &path))
        {
            self.send(output::Job::Load(path));
        }
    }

    fn show_library(&mut self, ctx: &egui::Context) {
        if self.library_window.open {
            ctx.send_viewport_cmd_to(library_viewport(), egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd_to(library_viewport(), egui::ViewportCommand::Focus);
        }
        self.library_window.open = true;
    }

    fn on_library_action(&mut self, ctx: &egui::Context, action: LibraryAction) {
        match action {
            LibraryAction::NewCapture => {
                // Close the library window first and give it time to disappear.
                self.library_window.open = false;
                self.on_editor_action(ctx, editor::Action::NewCapture);
                if let Some(at) = &mut self.delayed_capture {
                    *at = (*at).max(Instant::now() + HIDE_BEFORE_CAPTURE);
                    ctx.request_repaint_after(HIDE_BEFORE_CAPTURE);
                }
            }
            LibraryAction::Open(path) => {
                self.open_capture(path);
                show_window(ctx);
            }
            LibraryAction::CopyImage(path) => self.send(output::Job::CopyFile(path)),
            LibraryAction::Export(src) => {
                let name = output::stem_of(&src);
                self.image_dialog("Export image", name, move |dest| output::Job::ExportFile {
                    src,
                    dest,
                });
            }
            LibraryAction::ShowInExplorer(path) => show_in_explorer(&path),
            LibraryAction::Op(op) => self.send(output::Job::Library(op)),
        }
    }

    /// Keeps the filmstrip's list of recent captures in step with the library.
    fn refresh_recent(&mut self) {
        let Some(lib) = &self.library else { return };
        let rev = lib.revision();
        if rev == self.recent_revision {
            return;
        }
        self.recent_revision = rev;
        let q = sc_library::Query {
            limit: Some(editor::FILMSTRIP_LEN),
            ..sc_library::Query::default()
        };
        match lib.search(&q) {
            Ok(recent) => self.editor.set_recent(recent),
            Err(e) => tracing::warn!(error = %e, "listing recent captures failed"),
        }
    }

    /// Before quitting: queues unsaved edits and failed saves behind every job already queued
    /// (captures included), then waits for the worker to finish them all. Everything runs on
    /// the worker, one job at a time.
    fn finish_before_quit(&mut self) {
        if self.quitting {
            return;
        }
        self.quitting = true;
        let mut last = self.pending.retry();
        last.extend(self.editor.take_unsaved());
        for e in last {
            self.send_save(e);
        }
        if !self.saver.finish(QUIT_TIMEOUT) {
            tracing::error!("quitting before every save finished; see the errors above");
        }
    }

    fn send(&mut self, job: output::Job) {
        self.try_send(job);
    }

    /// Queues `job` for the worker. False (with a status) when the worker has stopped; from
    /// then on captures are refused (see [`output::PendingSaves::refusal`]).
    fn try_send(&mut self, job: output::Job) -> bool {
        let sent = self.saver.send(job);
        if !sent {
            tracing::error!("the output thread has stopped");
            self.pending.saving_stopped();
            self.set_status("Saving is unavailable; see the log");
        }
        sent
    }

    /// Sends a save tracked in `pending`; if it cannot be sent it is failed again, kept for
    /// retry, rather than waiting forever for a result.
    fn send_save(&mut self, export: editor::Export) -> bool {
        let seq = export.seq;
        let sent = self.try_send(output::Job::Save(export));
        if !sent {
            self.pending.unsent(seq);
        }
        sent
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
            editor::Action::OpenLibrary => self.show_library(ctx),
            editor::Action::Save => {
                if let Some(e) = self.editor.export() {
                    self.send(output::Job::Save(e));
                }
            }
            editor::Action::OpenCapture(path) => self.open_capture(path),
            editor::Action::Copy => {
                if let Some(e) = self.editor.export() {
                    self.send(output::Job::Copy(e));
                }
            }
            editor::Action::RetrySaves => {
                let mut all_sent = true;
                for e in self.pending.retry() {
                    all_sent &= self.send_save(e);
                }
                self.editor.set_alert((!all_sent).then(|| {
                    format!(
                        "Saving is unavailable because the output thread stopped (see the log). \
                         {} capture(s) or earlier edits could not be saved.",
                        self.pending.failed_count()
                    )
                }));
            }
            editor::Action::QuickExport => {
                if let Some(e) = self.editor.export() {
                    self.send(output::Job::QuickExport(e));
                }
            }
            editor::Action::SaveAs => {
                if let Some(e) = self.editor.export() {
                    let name = e.name.clone();
                    self.image_dialog("Save image as", name, move |path| output::Job::SaveAs {
                        export: e,
                        path,
                    });
                }
            }
        }
    }

    /// Asks for an image file name on a separate thread (the dialog blocks), then queues the
    /// job `make` builds for it.
    fn image_dialog(
        &mut self,
        title: &'static str,
        name: String,
        make: impl FnOnce(PathBuf) -> output::Job + Send + 'static,
    ) {
        if self.dialog_open.swap(true, Ordering::SeqCst) {
            return;
        }
        let saver = self.saver.sender();
        let open = Arc::clone(&self.dialog_open);
        let dir = self.library.as_ref().map(|l| l.root().to_path_buf());
        let spawned = std::thread::Builder::new()
            .name("save-as-dialog".into())
            .spawn(move || {
                let mut dialog = rfd::FileDialog::new()
                    .set_title(title)
                    .set_file_name(format!("{name}.png"));
                if let Some(dir) = dir {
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
                    let _ = saver.send(make(path));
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
    /// Also reached when Windows ends the session: nothing queued is dropped.
    fn on_exit(&mut self) {
        self.finish_before_quit();
    }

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
                self.finish_before_quit();
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            } else if event.id == *self.show_editor_item.id() {
                show_window(ctx);
            } else if event.id == *self.open_library_item.id() {
                self.show_library(ctx);
            } else if event.id == *self.cancel_delay_item.id() {
                self.cancel_delayed_capture();
            }
        }
        while let Ok(done) = self.saved_rx.try_recv() {
            if !done.message.is_empty() {
                self.set_status(&done.message);
            }
            if self.pending.finished(&done) {
                tracing::error!("an automatic save of earlier edits failed; kept for retry");
                let failed = self.pending.failed_count();
                self.editor.set_alert(Some(format!(
                    "{failed} capture(s) or earlier edits could not be saved. {}",
                    done.message
                )));
            } else if self.pending.failed_count() == 0 {
                self.editor.set_alert(None);
            }
            if let Some(s) = done.saved {
                self.editor
                    .mark_saved(s.generation, s.doc, s.path, s.version);
            }
            if let Some((from, to)) = &done.moved {
                self.editor.retarget(from, to);
                self.pending.retarget(from, to);
            }
            if let Some(opened) = done.opened {
                self.open_in_editor(ctx, opened);
            }
        }
        self.refresh_recent();
        // Closing the window hides it to the tray; Quit in the tray menu really quits.
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }
        if let Some(at) = self.delayed_capture {
            let now = Instant::now();
            if now >= at {
                self.cancel_delay_item.set_enabled(false);
                self.open_overlay(ctx);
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
        if self.library_window.open {
            let Self {
                library_window,
                library,
                thumbs,
                ..
            } = self;
            let now = jiff::ZonedDateTime::now();
            let builder = egui::ViewportBuilder::default()
                .with_title("Screen Clone - Library")
                .with_inner_size([1280.0, 820.0])
                .with_min_inner_size([960.0, 600.0]);
            let actions = ctx.show_viewport_immediate(library_viewport(), builder, |ui, _| {
                let actions = library_window.show(ui, library.as_deref(), Some(thumbs), &now);
                if ui.input(|i| i.viewport().close_requested()) {
                    library_window.open = false;
                }
                actions
            });
            for a in actions {
                self.on_library_action(&ctx, a);
            }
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

/// Replaces the editor's document with `opened`. Returns the save to send for the one it
/// replaces (tracked in `pending` until written). A fresh capture whose file could not be
/// written goes into `pending` as a failed save, so Retry and quitting write it.
fn switch_document(
    editor: &mut Editor,
    pending: &mut output::PendingSaves,
    ctx: &egui::Context,
    opened: output::Opened,
) -> Option<editor::Export> {
    let save = editor.take_unsaved();
    if let Some(e) = &save {
        tracing::info!(name = %e.name, "saving edits before switching documents");
        pending.track(e.clone());
    }
    let save_failed = opened.save_failed;
    editor.open_contents(
        ctx,
        opened.contents,
        opened.path,
        opened.version,
        opened.name,
    );
    if save_failed && let Some(e) = editor.export() {
        tracing::error!(name = %e.name, "the capture was not saved; kept for retry");
        pending.track_failed(e);
    }
    save
}

/// The longest quitting waits for queued captures and saves to be written.
const QUIT_TIMEOUT: Duration = Duration::from_secs(30);

/// How long the editor is given to disappear before a capture started from it freezes the screen.
const HIDE_BEFORE_CAPTURE: Duration = Duration::from_millis(250);

/// How long Windows is given to apply the capture exclusion before the screen is frozen.
const EXCLUDE_BEFORE_CAPTURE: Duration = Duration::from_millis(60);

fn library_viewport() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("screen-clone-library")
}

/// Opens the library index, starts the watcher, and on a background thread removes stale
/// leftovers of interrupted saves, catches up with the folder and purges old trash. Failures are logged; the app works without a library.
fn open_library(ctx: &egui::Context) -> (Option<Arc<Library>>, Option<sc_library::Watcher>) {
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
fn show_in_explorer(path: &Path) {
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

    #[test]
    fn open_paths_are_made_absolute() {
        let rel = Path::new("no-such-capture.scln");
        let err = format!("{:#}", open_file(rel).unwrap_err());
        let abs = std::env::current_dir().unwrap().join(rel);
        assert!(err.contains(&abs.display().to_string()), "{err}");
    }

    /// A worker on temp folders (never the real library). `dir` may be a file, so every save
    /// into the library fails.
    fn worker(root: &Path, db: &Path) -> output::Worker {
        let lib = sc_library::Library::open(&db.join("lib"), &db.join("library.db")).unwrap();
        output::Worker::new(
            FontBook::bundled(),
            false,
            Some(root.to_path_buf()),
            Some(Arc::new(lib)),
        )
    }

    fn capture() -> output::Job {
        let image = image::RgbaImage::from_pixel(5, 4, image::Rgba([1, 2, 3, 255]));
        output::Job::Capture(output::CaptureJob {
            id: 1,
            doc: sc_core::Document::new(sc_core::Size::new(5, 4)),
            image,
            stem: "cap".into(),
        })
    }

    #[test]
    fn retrying_a_failed_capture_after_newer_edits_were_saved_keeps_the_edits() {
        let tmp = tempfile::tempdir().unwrap();
        let blocked = tmp.path().join("not-a-folder");
        std::fs::write(&blocked, b"").unwrap();
        let ctx = egui::Context::default();
        let mut editor = Editor::new(FontBook::bundled());
        let mut pending = output::PendingSaves::default();
        // S1: the pristine capture, not written, kept for retry.
        let opened = worker(&blocked, &tmp.path().join("db1"))
            .run(capture())
            .opened
            .unwrap();
        assert!(switch_document(&mut editor, &mut pending, &ctx, opened).is_none());
        assert_eq!(pending.failed_count(), 1);
        // The folder works again; S3, the edited capture, is saved and creates file B.
        let ok_root = tmp.path().join("lib");
        std::fs::create_dir_all(&ok_root).unwrap();
        let working = worker(&ok_root, &tmp.path().join("db2"));
        let mut s3 = editor.export().unwrap();
        s3.doc
            .objects
            .push(sc_core::Object::new(sc_core::ObjectKind::Highlight {
                rect: sc_core::Rect::new(0.0, 0.0, 2.0, 2.0),
            }));
        let done3 = working.run(output::Job::Save(s3.clone()));
        let b = done3.saved.as_ref().unwrap().path.clone();
        // Retry is pressed before S3's result reaches the app: S1 runs after S3.
        let again = pending.retry();
        assert_eq!(again.len(), 1);
        let done1 = working.run(output::Job::Save(again.into_iter().next().unwrap()));
        assert!(done1.saved.is_none(), "{}", done1.message);
        assert_eq!(
            sc_format::read(&b).unwrap().document.objects,
            s3.doc.objects,
            "B keeps S3's edits"
        );
        assert!(!pending.finished(&done3));
        assert!(!pending.finished(&done1));
        assert!(pending.is_empty(), "nothing left to retry");
        let files = std::fs::read_dir(&ok_root)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .path()
                    .extension()
                    .is_some_and(|x| x == "scln")
            })
            .count();
        assert_eq!(files, 1);
    }

    #[test]
    fn a_capture_that_failed_to_save_is_retried_not_lost() {
        let tmp = tempfile::tempdir().unwrap();
        let blocked = tmp.path().join("not-a-folder");
        std::fs::write(&blocked, b"").unwrap();
        let ctx = egui::Context::default();
        let mut editor = Editor::new(FontBook::bundled());
        let mut pending = output::PendingSaves::default();
        let failing = worker(&blocked, &tmp.path().join("db1"));
        let done = failing.run(capture());
        let opened = done.opened.unwrap();
        assert!(
            opened.save_failed && opened.path.is_none(),
            "{}",
            done.message
        );
        assert!(switch_document(&mut editor, &mut pending, &ctx, opened).is_none());
        assert_eq!(pending.failed_count(), 1, "kept for retry");
        // Another capture opens; the unsaved one has no edits but is still not dropped.
        let ok_root = tmp.path().join("lib");
        std::fs::create_dir_all(&ok_root).unwrap();
        let working = worker(&ok_root, &tmp.path().join("db2"));
        let other = working.run(capture()).opened.unwrap();
        assert!(!other.save_failed);
        assert!(switch_document(&mut editor, &mut pending, &ctx, other).is_none());
        assert_eq!(pending.failed_count(), 1);
        // Retry (or quitting, which retries every failed save) writes it.
        let again = pending.retry();
        assert_eq!(again.len(), 1);
        for e in again {
            let done = working.run(output::Job::Save(e));
            assert!(!pending.finished(&done));
            assert!(done.saved.unwrap().path.exists());
        }
        assert_eq!(pending.failed_count(), 0);
        let files = std::fs::read_dir(&ok_root)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .path()
                    .extension()
                    .is_some_and(|x| x == "scln")
            })
            .count();
        assert_eq!(files, 2, "both captures are on disk");
    }
}
