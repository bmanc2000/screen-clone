//! The capture overlay: one borderless, top-most, fullscreen viewport per monitor showing the
//! frozen desktop. All decisions live in [`state::OverlayState`]; this module only draws it and
//! feeds it input.

pub mod slots;
pub mod state;

use eframe::egui::{
    self, Align2, Color32, ColorImage, CornerRadius, CursorIcon, FontId, Pos2, Rect, Stroke,
    StrokeKind, TextureHandle, TextureOptions, Vec2, ViewportBuilder, ViewportCommand, ViewportId,
    WindowLevel,
};
use sc_capture::{MonitorMapping, PxPoint, PxRect, Snapshot};

pub use state::Outcome;

use slots::{Slot, SlotState};
use state::{Handle, Key, OverlayState, Tool, ToolbarAction};

// The overlay always sits over a dimmed desktop, so it always uses the dark theme, whatever
// Windows' setting: its colours and its widgets' visuals both come from `theme::DARK`.
const ACCENT: Color32 = crate::theme::DARK.accent;
const DIM: Color32 = Color32::from_black_alpha(110);
const PANEL: Color32 = crate::theme::DARK.surface;
const TEXT: Color32 = crate::theme::DARK.text;
/// Handle hit radius in logical points; converted to pixels per monitor.
const GRAB_RADIUS_PT: f32 = 6.0;
/// Pixels shown on each side of the centre pixel in the magnifier.
const MAG_RADIUS: i32 = 7;
/// Size of one magnified pixel, in points.
const MAG_CELL: f32 = 9.0;
/// Times to retry taking keyboard focus for the overlay.
const FOCUS_ATTEMPTS: u32 = 5;

/// A running capture overlay.
pub struct Overlay {
    snapshot: Snapshot,
    state: OverlayState,
    textures: Vec<TextureHandle>,
    slots: Vec<Slot>,
    /// Makes viewport ids and window titles unique per capture.
    session: u64,
    /// Index of the frame (monitor) that shows the toolbar and gets keyboard focus.
    home: usize,
    focus_attempts: u32,
    last_focus_attempt: Option<std::time::Instant>,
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
            slots: Vec::new(),
            session,
            home,
            focus_attempts: 0,
            last_focus_attempt: None,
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
            let max_side = ctx.input(|i| i.max_texture_side);
            self.textures = self
                .snapshot
                .frames()
                .iter()
                .enumerate()
                .map(|(i, f)| {
                    ctx.load_texture(
                        format!("overlay-{i}"),
                        texture_image(&f.image, max_side),
                        TextureOptions::NEAREST,
                    )
                })
                .collect();
            self.slots =
                slots::initial_slots(self.snapshot.frames().iter().map(|f| f.monitor.index));
            // Ctrl +/- would change the points-to-pixels scale under the user's selection.
            ctx.options_mut(|o| o.zoom_with_keyboard = false);
        }
        for slot in 0..self.slots.len() {
            if self.slots[slot].state == SlotState::Closed {
                continue; // Not showing a viewport this frame closes its window.
            }
            let id = ViewportId::from_hash_of(("screen-clone-overlay", self.session, slot));
            // `with_monitor` makes the window borderless fullscreen on the toolkit's monitor with
            // the frame's enumeration index; `verify_slot` checks where it really landed.
            let builder = ViewportBuilder::default()
                .with_title(self.window_title(slot))
                .with_decorations(false)
                .with_resizable(false)
                .with_taskbar(false)
                .with_window_level(WindowLevel::AlwaysOnTop)
                .with_active(self.slots[slot].frame == self.home)
                .with_monitor(self.slots[slot].monitor_index);
            ctx.show_viewport_immediate(id, builder, |ui, _class| {
                self.monitor_ui(ui, slot);
            });
            if self.state.outcome().is_some() {
                break;
            }
        }
    }

    fn window_title(&self, slot: usize) -> String {
        format!("Screen Clone capture {}-{slot}", self.session)
    }

    fn monitor_ui(&mut self, ui: &mut egui::Ui, slot: usize) {
        let ctx = ui.ctx().clone();
        self.verify_slot(&ctx, slot);
        if !self.slots[slot].is_showing() {
            // Paint nothing until the window is known to be on the right monitor.
            if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.state.key(Key::Escape, false);
            }
            return;
        }
        let index = self.slots[slot].frame;
        let monitor = self.snapshot.frames()[index].monitor.rect;
        let screen = ctx.content_rect();
        let map = MonitorMapping::new(monitor, screen.width());
        let is_home = index == self.home_frame();
        if is_home {
            self.ensure_focus(&ctx, slot);
        }

        // Toolbar first, so its rectangle is known when deciding who gets a click.
        let toolbar_rect = is_home.then(|| self.toolbar(&ctx, screen));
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

    /// Checks that a slot's window really covers the monitor whose frame it shows (see
    /// [`slots`]). A window that matches no free frame is closed; if every window closes, the
    /// capture is cancelled.
    fn verify_slot(&mut self, ctx: &egui::Context, slot: usize) {
        if !matches!(self.slots[slot].state, SlotState::Pending { .. }) {
            return;
        }
        // Native scale, not `pixels_per_point`, which includes egui's zoom factor.
        let measured = ctx.input(|i| {
            let ppp = i.viewport().native_pixels_per_point?;
            i.viewport().inner_rect.map(|r| {
                #[allow(clippy::cast_possible_truncation)]
                let px = |v: f32| (v * ppp).round() as i32;
                PxRect::from_edges(px(r.min.x), px(r.min.y), px(r.max.x), px(r.max.y))
            })
        });
        let rects: Vec<PxRect> = self
            .snapshot
            .frames()
            .iter()
            .map(|f| f.monitor.rect)
            .collect();
        let before = self.slots[slot].frame;
        match slots::verify(&mut self.slots, slot, measured, &rects) {
            SlotState::Showing => {
                let frame = self.slots[slot].frame;
                if frame != before {
                    tracing::info!(slot, frame, "overlay window re-matched to its monitor");
                }
            }
            SlotState::Closed => {
                tracing::warn!(
                    slot,
                    ?measured,
                    expected = ?rects[before],
                    "an overlay window did not land on a free captured monitor; closing it"
                );
                if self.slots.iter().all(|s| s.state == SlotState::Closed) {
                    tracing::error!(
                        "no overlay window reached its monitor; cancelling the capture"
                    );
                    self.state.key(Key::Escape, false);
                }
            }
            SlotState::Pending { .. } => ctx.request_repaint(),
        }
    }

    /// The frame whose window carries the toolbar and keyboard focus: the monitor under the
    /// cursor if its window is showing, otherwise the first showing one.
    fn home_frame(&self) -> usize {
        if self
            .slots
            .iter()
            .any(|s| s.is_showing() && s.frame == self.home)
        {
            return self.home;
        }
        self.slots
            .iter()
            .find(|s| s.is_showing())
            .map_or(self.home, |s| s.frame)
    }

    /// Makes sure the home overlay has keyboard focus. After a delayed capture Windows' foreground
    /// lock can refuse a plain focus request, so fall back to a Win32 call.
    fn ensure_focus(&mut self, ctx: &egui::Context, slot: usize) {
        if ctx.input(|i| i.viewport().focused) == Some(true)
            || self.focus_attempts >= FOCUS_ATTEMPTS
        {
            return;
        }
        let now = std::time::Instant::now();
        let due = self
            .last_focus_attempt
            .is_none_or(|t| now.duration_since(t) >= std::time::Duration::from_millis(150));
        if due {
            ctx.send_viewport_cmd(ViewportCommand::Focus);
            if self.focus_attempts > 0 {
                let ok = sc_capture::bring_to_front(&self.window_title(slot));
                tracing::debug!(ok, attempt = self.focus_attempts, "forcing overlay focus");
            }
            self.focus_attempts += 1;
            self.last_focus_attempt = Some(now);
            if self.focus_attempts == FOCUS_ATTEMPTS {
                tracing::warn!(
                    "the overlay could not take keyboard focus; use the mouse or toolbar"
                );
            }
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(150));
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

        painter.rect_filled(zoom.expand(3.0), 4.0, PANEL);
        // Draw the part of the window each monitor covers; pixels off every monitor stay empty
        // rather than repeating the edge.
        let window = PxRect::from_edges(
            p.x - MAG_RADIUS,
            p.y - MAG_RADIUS,
            p.x + MAG_RADIUS + 1,
            p.y + MAG_RADIUS + 1,
        );
        for (frame, texture) in self.snapshot.frames().iter().zip(&self.textures) {
            let f = frame.monitor.rect;
            let Some(part) = window.intersect(&f) else {
                continue;
            };
            #[allow(clippy::cast_precision_loss)]
            let (dest, uv) = {
                let cell = |v: i32| v as f32 * MAG_CELL;
                let dest = Rect::from_min_size(
                    zoom.min + Vec2::new(cell(part.x - window.x), cell(part.y - window.y)),
                    Vec2::new(part.width as f32 * MAG_CELL, part.height as f32 * MAG_CELL),
                );
                let (fw, fh) = (f.width as f32, f.height as f32);
                let uv = Rect::from_min_max(
                    Pos2::new((part.x - f.x) as f32 / fw, (part.y - f.y) as f32 / fh),
                    Pos2::new(
                        (part.right() - f.x) as f32 / fw,
                        (part.bottom() - f.y) as f32 / fh,
                    ),
                );
                (dest, uv)
            };
            painter.image(texture.id(), dest, uv, Color32::WHITE);
        }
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
                    .stroke(Stroke::new(1.0, crate::theme::DARK.border))
                    .show(ui, |ui| {
                        // Not the app's theme: in light mode its pale button fills would sit
                        // under this panel's light text with no contrast.
                        ui.set_visuals(crate::theme::visuals(egui::Theme::Dark));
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
                            .color(crate::theme::DARK.text_muted),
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

/// The image to upload for a monitor: the capture itself, or a downscaled copy when the monitor is
/// larger than the GPU's maximum texture size (the overlay then shows it slightly softened; the
/// saved capture always uses the full-resolution pixels).
fn texture_image(img: &sc_capture::RgbaImage, max_side: usize) -> ColorImage {
    let (w, h) = img.dimensions();
    let max = u32::try_from(max_side).unwrap_or(u32::MAX).max(1);
    if w <= max && h <= max {
        return ColorImage::from_rgba_unmultiplied([w as usize, h as usize], img.as_raw());
    }
    let scale = f64::from(max) / f64::from(w.max(h));
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let (sw, sh) = (
        ((f64::from(w) * scale).floor() as u32).clamp(1, max),
        ((f64::from(h) * scale).floor() as u32).clamp(1, max),
    );
    tracing::warn!(
        w,
        h,
        max,
        "monitor is larger than the maximum texture size; downscaling the overlay image"
    );
    let small = image::imageops::resize(img, sw, sh, image::imageops::FilterType::Triangle);
    ColorImage::from_rgba_unmultiplied([sw as usize, sh as usize], small.as_raw())
}

fn to_rect(map: &MonitorMapping, r: &PxRect) -> Rect {
    let (l, t, rt, b) = map.rect_to_points(r);
    Rect::from_min_max(Pos2::new(l, t), Pos2::new(rt, b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_monitor_images_are_downscaled_to_fit() {
        let img = sc_capture::RgbaImage::new(100, 40);
        assert_eq!(texture_image(&img, 2048).resolution(), [100, 40]);
        assert_eq!(texture_image(&img, 50).resolution(), [50, 20]);
    }
}
