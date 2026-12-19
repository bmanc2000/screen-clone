//! The capture overlay: one borderless, top-most, fullscreen viewport per monitor showing the
//! frozen desktop. All decisions live in [`state::OverlayState`]; this module only draws it and
//! feeds it input.

pub mod state;

use eframe::egui::{
    self, Align2, Color32, ColorImage, CornerRadius, CursorIcon, FontId, Pos2, Rect, Stroke,
    StrokeKind, TextureHandle, TextureOptions, Vec2, ViewportBuilder, ViewportCommand, ViewportId,
    WindowLevel,
};
use sc_capture::{MonitorMapping, PxPoint, PxRect, Snapshot};

pub use state::Outcome;
use state::{Handle, Key, OverlayState, Tool, ToolbarAction};

const ACCENT: Color32 = Color32::from_rgb(0x8B, 0x6C, 0xFF);
const DIM: Color32 = Color32::from_black_alpha(110);
const PANEL: Color32 = Color32::from_rgba_premultiplied(0x17, 0x1A, 0x21, 0xF0);
const TEXT: Color32 = Color32::from_rgb(0xE7, 0xE9, 0xEE);
/// Handle hit radius in logical points; converted to pixels per monitor.
const GRAB_RADIUS_PT: f32 = 6.0;
/// Pixels shown on each side of the centre pixel in the magnifier.
const MAG_RADIUS: i32 = 7;
/// Size of one magnified pixel, in points.
const MAG_CELL: f32 = 9.0;

/// A running capture overlay.
pub struct Overlay {
    snapshot: Snapshot,
    state: OverlayState,
    textures: Vec<TextureHandle>,
    /// Makes viewport ids unique per capture, so each capture gets fresh windows.
    session: u64,
    /// Index of the monitor that shows the toolbar and gets keyboard focus.
    home: usize,
    focus_sent: bool,
}

impl std::fmt::Debug for Overlay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Overlay")
            .field("state", &self.state)
            .field("session", &self.session)
            .finish_non_exhaustive()
    }
}

impl Overlay {
    pub fn new(snapshot: Snapshot, tool: Tool, include_cursor: bool, session: u64) -> Self {
        let state = OverlayState::from_snapshot(&snapshot).with_options(tool, include_cursor);
        let home_rect = snapshot
            .cursor()
            .map_or(snapshot.primary_monitor(), |c| snapshot.nearest_monitor(c))
            .monitor
            .rect;
        let home = snapshot
            .frames()
            .iter()
            .position(|f| f.monitor.rect == home_rect)
            .unwrap_or(0);
        Self {
            snapshot,
            state,
            textures: Vec::new(),
            session,
            home,
            focus_sent: false,
        }
    }

    pub fn outcome(&self) -> Option<Outcome> {
        self.state.outcome()
    }

    pub fn snapshot(&self) -> &Snapshot {
        &self.snapshot
    }

    pub fn tool(&self) -> Tool {
        self.state.tool()
    }

    pub fn include_cursor(&self) -> bool {
        self.state.include_cursor()
    }

    /// Shows (or keeps showing) every monitor's overlay window. Call once per frame of the root.
    pub fn show(&mut self, ctx: &egui::Context) {
        if self.textures.is_empty() {
            self.textures = self
                .snapshot
                .frames()
                .iter()
                .enumerate()
                .map(|(i, f)| {
                    let size = [f.image.width() as usize, f.image.height() as usize];
                    let img = ColorImage::from_rgba_unmultiplied(size, f.image.as_raw());
                    ctx.load_texture(format!("overlay-{i}"), img, TextureOptions::NEAREST)
                })
                .collect();
        }
        for index in 0..self.snapshot.frames().len() {
            let id = ViewportId::from_hash_of(("screen-clone-overlay", self.session, index));
            // `with_monitor` makes the window borderless fullscreen on that monitor. Its index
            // follows winit's monitor order, which like xcap's comes from EnumDisplayMonitors.
            let builder = ViewportBuilder::default()
                .with_title("Screen Clone capture")
                .with_decorations(false)
                .with_resizable(false)
                .with_taskbar(false)
                .with_window_level(WindowLevel::AlwaysOnTop)
                .with_active(index == self.home)
                .with_monitor(index);
            ctx.show_viewport_immediate(id, builder, |ui, _class| {
                self.monitor_ui(ui, index);
            });
            if self.state.outcome().is_some() {
                break;
            }
        }
    }

    fn monitor_ui(&mut self, ui: &mut egui::Ui, index: usize) {
        let ctx = ui.ctx().clone();
        let monitor = self.snapshot.frames()[index].monitor.rect;
        let screen = ctx.content_rect();
        let map = MonitorMapping::new(monitor, screen.width());

        if index == self.home && !self.focus_sent {
            ctx.send_viewport_cmd(ViewportCommand::Focus);
            self.focus_sent = true;
        }

        // Toolbar first, so its rectangle is known when deciding who gets a click.
        let toolbar_rect = (index == self.home).then(|| self.toolbar(&ctx, screen));
        self.handle_input(&ctx, &map, toolbar_rect);

        let painter = ui.painter();
        painter.image(
            self.textures[index].id(),
            screen,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );
        self.paint_selection(painter, &map, screen);
        self.paint_magnifier(painter, &map, screen);
    }

    fn handle_input(&mut self, ctx: &egui::Context, map: &MonitorMapping, toolbar: Option<Rect>) {
        let to_px = |p: Pos2| map.to_virtual(p.x, p.y);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let radius = (GRAB_RADIUS_PT * map.scale).round().max(1.0) as u32;
        let over_toolbar = |p: Pos2| toolbar.is_some_and(|r| r.contains(p));

        let (pos, pressed, released, double, close, keys, shift) = ctx.input(|i| {
            let keys: Vec<Key> = [
                (egui::Key::ArrowLeft, Key::Left),
                (egui::Key::ArrowRight, Key::Right),
                (egui::Key::ArrowUp, Key::Up),
                (egui::Key::ArrowDown, Key::Down),
                (egui::Key::Enter, Key::Enter),
                (egui::Key::Space, Key::Space),
                (egui::Key::Escape, Key::Escape),
            ]
            .into_iter()
            .filter(|(k, _)| i.key_pressed(*k))
            .map(|(_, k)| k)
            .collect();
            (
                i.pointer.latest_pos(),
                i.pointer.primary_pressed(),
                i.pointer.primary_released(),
                i.pointer
                    .button_double_clicked(egui::PointerButton::Primary),
                i.viewport().close_requested(),
                keys,
                i.modifiers.shift,
            )
        });

        if close {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.state.key(Key::Escape, false);
        }
        if let Some(pos) = pos {
            let p = to_px(pos);
            if pressed && !over_toolbar(pos) {
                self.state.pointer_pressed(p, radius);
            } else {
                self.state.pointer_moved(p);
            }
            // A quick click can press and release within one frame, so check both.
            if released && self.state.is_dragging() {
                self.state.pointer_released(p);
            }
            if double && !over_toolbar(pos) {
                self.state.double_clicked(p);
            }
            if !over_toolbar(pos) {
                ctx.set_cursor_icon(self.cursor_icon(p, radius));
            }
        }
        for k in keys {
            self.state.key(k, shift);
        }
    }

    fn cursor_icon(&self, p: PxPoint, radius: u32) -> CursorIcon {
        match self.state.handle_at(p, radius) {
            Some(Handle::NorthWest | Handle::SouthEast) => CursorIcon::ResizeNwSe,
            Some(Handle::NorthEast | Handle::SouthWest) => CursorIcon::ResizeNeSw,
            Some(Handle::North | Handle::South) => CursorIcon::ResizeVertical,
            Some(Handle::East | Handle::West) => CursorIcon::ResizeHorizontal,
            None if self.state.selection().is_some_and(|s| s.contains(p)) => CursorIcon::Move,
            None => CursorIcon::Crosshair,
        }
    }

    fn paint_selection(&self, painter: &egui::Painter, map: &MonitorMapping, screen: Rect) {
        let bright = self
            .state
            .current_rect()
            .or_else(|| self.state.hovered_window());
        let Some(region) = bright else {
            painter.rect_filled(screen, 0.0, DIM);
            return;
        };
        let sel = to_rect(map, &region);
        // Dim the four bands around the bright rectangle.
        let (scr, lit) = (screen, sel.intersect(screen));
        if lit.is_positive() {
            for band in [
                Rect::from_min_max(scr.min, Pos2::new(scr.max.x, lit.min.y)),
                Rect::from_min_max(Pos2::new(scr.min.x, lit.max.y), scr.max),
                Rect::from_min_max(
                    Pos2::new(scr.min.x, lit.min.y),
                    Pos2::new(lit.min.x, lit.max.y),
                ),
                Rect::from_min_max(
                    Pos2::new(lit.max.x, lit.min.y),
                    Pos2::new(scr.max.x, lit.max.y),
                ),
            ] {
                if band.is_positive() {
                    painter.rect_filled(band, 0.0, DIM);
                }
            }
        } else {
            painter.rect_filled(screen, 0.0, DIM);
        }
        painter.rect_stroke(sel, 0.0, Stroke::new(2.0, ACCENT), StrokeKind::Outside);

        if self.state.current_rect().is_some() {
            if self.state.selection().is_some() {
                for h in Handle::ALL {
                    let (hx, hy) = map.to_points(h.position(&region));
                    let hr = Rect::from_center_size(Pos2::new(hx, hy), Vec2::splat(8.0));
                    painter.rect_filled(hr, 2.0, Color32::WHITE);
                    painter.rect_stroke(hr, 2.0, Stroke::new(1.5, ACCENT), StrokeKind::Inside);
                }
            }
            let label = format!("{} × {}", region.width, region.height);
            let font = FontId::proportional(13.0);
            let galley = painter.layout_no_wrap(label, font, TEXT);
            let size = galley.size() + Vec2::new(12.0, 6.0);
            let above = sel.min.y - size.y - 6.0;
            let top = if above >= screen.min.y {
                above
            } else {
                sel.min.y + 6.0
            };
            let pill = Rect::from_min_size(Pos2::new(sel.min.x.max(screen.min.x), top), size);
            painter.rect_filled(pill, CornerRadius::same(6), PANEL);
            painter.galley(pill.min + Vec2::new(6.0, 3.0), galley, TEXT);
        }
    }

    fn paint_magnifier(&self, painter: &egui::Painter, map: &MonitorMapping, screen: Rect) {
        if !self.state.show_magnifier() {
            return;
        }
        let Some(p) = self.state.pointer() else {
            return;
        };
        if !map.monitor.contains(p) {
            return;
        }
        let Some(frame_index) = self
            .snapshot
            .frames()
            .iter()
            .position(|f| f.monitor.rect.contains(p))
        else {
            return;
        };
        let frame = &self.snapshot.frames()[frame_index].monitor.rect;
        #[allow(clippy::cast_precision_loss)]
        let span = (2 * MAG_RADIUS + 1) as f32;
        let side = span * MAG_CELL;
        let info_h = 40.0;
        let (px, py) = map.to_points(p);
        let mut origin = Pos2::new(px + 24.0, py + 24.0);
        if origin.x + side > screen.max.x {
            origin.x = px - 24.0 - side;
        }
        if origin.y + side + info_h > screen.max.y {
            origin.y = py - 24.0 - side - info_h;
        }
        let zoom = Rect::from_min_size(origin, Vec2::splat(side));

        // UV of the pixels around `p` in that monitor's texture (may run off the edge: clamped).
        #[allow(clippy::cast_precision_loss)]
        let uv = {
            let (fw, fh) = (frame.width as f32, frame.height as f32);
            let lx = (p.x - frame.x - MAG_RADIUS) as f32;
            let ly = (p.y - frame.y - MAG_RADIUS) as f32;
            Rect::from_min_size(Pos2::new(lx / fw, ly / fh), Vec2::new(span / fw, span / fh))
        };
        painter.rect_filled(zoom.expand(3.0), 4.0, PANEL);
        painter.image(self.textures[frame_index].id(), zoom, uv, Color32::WHITE);
        let grid = Stroke::new(0.5, Color32::from_white_alpha(40));
        for i in 1..=(2 * MAG_RADIUS) {
            #[allow(clippy::cast_precision_loss)]
            let o = i as f32 * MAG_CELL;
            painter.line_segment(
                [zoom.min + Vec2::new(o, 0.0), zoom.min + Vec2::new(o, side)],
                grid,
            );
            painter.line_segment(
                [zoom.min + Vec2::new(0.0, o), zoom.min + Vec2::new(side, o)],
                grid,
            );
        }
        #[allow(clippy::cast_precision_loss)]
        let centre = Rect::from_min_size(
            zoom.min + Vec2::splat(MAG_RADIUS as f32 * MAG_CELL),
            Vec2::splat(MAG_CELL),
        );
        painter.rect_stroke(centre, 0.0, Stroke::new(1.5, ACCENT), StrokeKind::Middle);

        let info = Rect::from_min_size(
            Pos2::new(zoom.min.x - 3.0, zoom.max.y + 3.0),
            Vec2::new(side + 6.0, info_h),
        );
        painter.rect_filled(info, 4.0, PANEL);
        let colour = self.snapshot.pixel_at(p).map_or_else(
            || "—".to_owned(),
            |[r, g, b, _]| format!("#{r:02X}{g:02X}{b:02X}"),
        );
        painter.text(
            info.min + Vec2::new(8.0, 6.0),
            Align2::LEFT_TOP,
            format!("{}, {}", p.x, p.y),
            FontId::monospace(12.0),
            TEXT,
        );
        painter.text(
            info.min + Vec2::new(8.0, 22.0),
            Align2::LEFT_TOP,
            colour,
            FontId::monospace(12.0),
            TEXT,
        );
    }

    /// The floating toolbar; returns its screen rectangle.
    fn toolbar(&mut self, ctx: &egui::Context, screen: Rect) -> Rect {
        let mut action = None;
        let mut key = None;
        let response = egui::Area::new(egui::Id::unique(("overlay-toolbar", self.session)))
            .order(egui::Order::Foreground)
            .anchor(Align2::CENTER_TOP, Vec2::new(0.0, 16.0))
            .constrain_to(screen)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(PANEL)
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::symmetric(10, 8))
                    .stroke(Stroke::new(1.0, Color32::from_rgb(0x2A, 0x2F, 0x3A)))
                    .show(ui, |ui| {
                        ui.visuals_mut().override_text_color = Some(TEXT);
                        ui.horizontal(|ui| {
                            let tool = self.state.tool();
                            if ui
                                .selectable_label(tool == Tool::Region, "Region")
                                .clicked()
                            {
                                action = Some(ToolbarAction::Region);
                            }
                            if ui
                                .selectable_label(tool == Tool::Window, "Window")
                                .clicked()
                            {
                                action = Some(ToolbarAction::Window);
                            }
                            if ui.button("Fullscreen").clicked() {
                                action = Some(ToolbarAction::Fullscreen);
                            }
                            if ui.button("All monitors").clicked() {
                                action = Some(ToolbarAction::AllMonitors);
                            }
                            ui.separator();
                            if ui
                                .button("3 s delay")
                                .on_hover_text("Close, wait 3 seconds, then capture again")
                                .clicked()
                            {
                                action = Some(ToolbarAction::Delay);
                            }
                            if ui
                                .selectable_label(self.state.include_cursor(), "Cursor")
                                .on_hover_text("Include the mouse cursor")
                                .clicked()
                            {
                                action = Some(ToolbarAction::ToggleCursor);
                            }
                            ui.separator();
                            let can_accept = self.state.selection().is_some();
                            if ui
                                .add_enabled(can_accept, egui::Button::new("Capture"))
                                .on_hover_text("Enter")
                                .clicked()
                            {
                                key = Some(Key::Enter);
                            }
                            if ui.button("Cancel").on_hover_text("Esc").clicked() {
                                key = Some(Key::Escape);
                            }
                        });
                        ui.label(
                            egui::RichText::new(
                                "Drag a region · click a window · Space: this screen · \
                                 arrows nudge (Shift ×10) · Enter: capture · Esc: cancel",
                            )
                            .size(11.0)
                            .color(Color32::from_rgb(0x9A, 0xA3, 0xB2)),
                        );
                    });
            })
            .response;
        if let Some(a) = action {
            self.state.toolbar(a);
        }
        if let Some(k) = key {
            self.state.key(k, false);
        }
        response.rect
    }
}

fn to_rect(map: &MonitorMapping, r: &PxRect) -> Rect {
    let (l, t, rt, b) = map.rect_to_points(r);
    Rect::from_min_max(Pos2::new(l, t), Pos2::new(rt, b))
}
