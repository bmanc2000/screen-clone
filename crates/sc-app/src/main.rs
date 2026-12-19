//! Screen Clone desktop app: tray icon, global hotkeys and the capture overlay (M1).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod capture;
mod hotkeys;
mod output;
mod overlay;

use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use eframe::egui;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use sc_capture::{CaptureBackend, PxRect, Snapshot};
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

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

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Screen Clone")
            .with_inner_size([460.0, 300.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Screen Clone",
        options,
        Box::new(|cc| {
            let mut app = App::new(&cc.egui_ctx)?;
            // `screen-clone --capture` opens the overlay straight away, like pressing the hotkey.
            if std::env::args().skip(1).any(|a| a == "--capture") {
                app.open_overlay();
            }
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| anyhow::anyhow!("{e}"))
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
    /// The single worker that copies and saves captures, and its one-line results.
    saver: Sender<output::SaveJob>,
    saved_rx: Receiver<String>,
    status: Option<String>,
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

        let cancel_delay_item = MenuItem::new("Cancel delayed capture", false, None);
        let quit = MenuItem::new("Quit Screen Clone", true, None);
        let menu = Menu::new();
        menu.append(&cancel_delay_item)
            .and_then(|()| menu.append(&quit))
            .context("building the tray menu")?;
        let tray = TrayIconBuilder::new()
            .with_tooltip("Screen Clone")
            .with_icon(tray_icon_image()?)
            .with_menu(Box::new(menu))
            .build()
            .context("creating the tray icon")?;

        let (saved_tx, saved_rx) = channel();
        let wake = ctx.clone();
        let saver = output::spawn_saver(move |msg| {
            let _ = saved_tx.send(msg);
            wake.request_repaint();
        });
        Ok(Self {
            _hotkeys: manager,
            _tray: tray,
            quit_id: quit.id().clone(),
            cancel_delay_item,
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

    fn on_action(&mut self, action: Action) {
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
                        self.finish(&s, r, self.include_cursor);
                    }
                }
                None => self.status = Some("No region captured yet".into()),
            },
            Action::CaptureActiveWindow => {
                if let Some(s) = self.snapshot() {
                    match s.focused_window().map(|w| w.rect) {
                        Some(r) => self.finish(&s, r, self.include_cursor),
                        None => self.status = Some("No active window to capture".into()),
                    }
                }
            }
            Action::OpenLibrary => {
                tracing::info!("the library arrives in milestone M4");
                self.status = Some("The library arrives in milestone M4".into());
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

    /// Renders the region, then saves and copies it on a worker thread.
    fn finish(&mut self, snapshot: &Snapshot, rect: PxRect, include_cursor: bool) {
        let Some(img) = capture::render(snapshot, &rect, include_cursor) else {
            self.status = Some("That region is off screen".into());
            return;
        };
        self.last_region = Some(rect);
        let taken = output::local_time(snapshot.taken_at());
        if self
            .saver
            .send(output::SaveJob { image: img, taken })
            .is_err()
        {
            tracing::error!("the capture saver thread has stopped");
            self.status = Some("Saving is unavailable; see the log".into());
        }
    }

    fn cancel_delayed_capture(&mut self) {
        if self.delayed_capture.take().is_some() {
            tracing::info!("delayed capture cancelled");
            self.status = Some("Delayed capture cancelled".into());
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
            Outcome::Accept(rect) => self.finish(overlay.snapshot(), rect, self.include_cursor),
            Outcome::Cancel => tracing::info!("capture cancelled"),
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
                self.on_action(action);
            }
        }
        while let Ok(event) = self.menu_events.try_recv() {
            if event.id == self.quit_id {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            } else if event.id == *self.cancel_delay_item.id() {
                self.cancel_delayed_capture();
            }
        }
        while let Ok(msg) = self.saved_rx.try_recv() {
            self.status = Some(msg);
        }
        if let Some(at) = self.delayed_capture {
            let now = Instant::now();
            if now >= at {
                self.cancel_delay_item.set_enabled(false);
                self.open_overlay();
            } else {
                ctx.request_repaint_after(at - now);
            }
        }
        self.poll_overlay(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let mut cancel_delay = false;
        egui::CentralPanel::default().show(ui, |ui| {
            ui.heading("Screen Clone is running");
            ui.label("Hotkeys:");
            for (action, result) in &self.registered {
                let state = match result {
                    Ok(()) => action.default_hotkey().to_string(),
                    Err(e) => format!("unavailable: {e}"),
                };
                ui.label(format!("{}: {state}", action.label()));
            }
            if let Some(at) = self.delayed_capture {
                let left = at.saturating_duration_since(Instant::now());
                ui.horizontal(|ui| {
                    ui.label(format!("Capturing in {:.0} s…", left.as_secs_f32().ceil()));
                    cancel_delay = ui.button("Cancel").clicked();
                });
                ui.ctx().request_repaint_after(Duration::from_millis(250));
            }
            if let Some(s) = &self.status {
                ui.separator();
                ui.label(s);
            }
        });
        if cancel_delay {
            self.cancel_delayed_capture();
        }
        if let Some(overlay) = &mut self.overlay {
            overlay.show(ui.ctx());
        }
        // An outcome reached inside the overlay this frame is handled on the next pass.
        if self.overlay.as_ref().is_some_and(|o| o.outcome().is_some()) {
            ui.ctx().request_repaint();
        }
    }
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
