//! Screen Clone desktop app. M0: tray icon plus global hotkeys that log what they would do.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod hotkeys;

use std::sync::mpsc::{Receiver, channel};

use anyhow::{Context as _, Result};
use eframe::egui;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use hotkeys::Action;

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Screen Clone")
            .with_inner_size([420.0, 260.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Screen Clone",
        options,
        Box::new(|cc| Ok(Box::new(App::new(&cc.egui_ctx)?))),
    )
    .map_err(|e| anyhow::anyhow!("{e}"))
}

struct App {
    // Kept alive for the life of the app: dropping them unregisters the hotkeys and tray icon.
    _hotkeys: GlobalHotKeyManager,
    _tray: TrayIcon,
    quit_id: tray_icon::menu::MenuId,
    hotkey_events: Receiver<GlobalHotKeyEvent>,
    menu_events: Receiver<MenuEvent>,
    registered: Vec<(Action, Result<(), String>)>,
    last_event: Option<String>,
}

impl std::fmt::Debug for App {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("App")
            .field("last_event", &self.last_event)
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

        let quit = MenuItem::new("Quit Screen Clone", true, None);
        let menu = Menu::new();
        menu.append(&quit).context("building the tray menu")?;
        let tray = TrayIconBuilder::new()
            .with_tooltip("Screen Clone")
            .with_icon(tray_icon_image()?)
            .with_menu(Box::new(menu))
            .build()
            .context("creating the tray icon")?;

        Ok(Self {
            _hotkeys: manager,
            _tray: tray,
            quit_id: quit.id().clone(),
            hotkey_events,
            menu_events,
            registered,
            last_event: None,
        })
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        while let Ok(event) = self.hotkey_events.try_recv() {
            if event.state == HotKeyState::Pressed
                && let Some(action) = Action::from_hotkey_id(event.id)
            {
                tracing::info!(action = action.label(), "hotkey pressed");
                self.last_event = Some(format!("{} pressed", action.label()));
            }
        }
        while let Ok(event) = self.menu_events.try_recv() {
            if event.id == self.quit_id {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ui, |ui| {
            ui.heading("Screen Clone is running");
            ui.label("Capturing arrives in milestone M1. Hotkeys:");
            for (action, result) in &self.registered {
                let state = match result {
                    Ok(()) => action.default_hotkey().to_string(),
                    Err(e) => format!("unavailable: {e}"),
                };
                ui.label(format!("{}: {state}", action.label()));
            }
            if let Some(e) = &self.last_event {
                ui.separator();
                ui.label(e);
            }
        });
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
