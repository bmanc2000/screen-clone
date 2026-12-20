//! Small custom widgets: vector icons, icon buttons, segmented controls and toggle switches.

use eframe::egui::{
    self, Color32, CornerRadius, Pos2, Rect, Response, Role, Sense, Shape, Stroke, StrokeKind, Ui,
    Vec2, WidgetInfo, pos2, vec2,
};

use crate::theme;

/// Icons drawn with lines, so they are crisp at any scale and need no icon font.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Select,
    Arrow,
    Shape,
    Text,
    Crop,
    Undo,
    Redo,
    Library,
    Capture,
    Copy,
    Save,
    Export,
    Theme,
    Eye,
    EyeOff,
    Folder,
    Star,
    StarFilled,
    Clock,
    Trash,
    Tag,
    Search,
    Grid,
    List,
    Window,
    Callout,
    Step,
    Highlight,
    Blur,
    Spotlight,
    Magnify,
    Pen,
    Picker,
    Lock,
    Unlock,
    Up,
    Down,
    Effects,
}

fn poly(painter: &egui::Painter, pts: Vec<Pos2>, stroke: Stroke) {
    painter.add(Shape::line(pts, stroke));
}

/// Paints `icon` centred in `r` (designed on a 16 × 16 grid).
#[allow(clippy::too_many_lines, clippy::many_single_char_names)] // a few strokes per icon
pub fn paint_icon(painter: &egui::Painter, r: Rect, icon: Icon, color: Color32) {
    let s = r.width().min(r.height()) / 16.0;
    let o = r.center() - vec2(8.0, 8.0) * s;
    let p = |x: f32, y: f32| o + vec2(x, y) * s;
    let st = Stroke::new(1.5 * s.max(1.0), color);
    match icon {
        Icon::Select => {
            painter.add(Shape::convex_polygon(
                vec![p(4.0, 2.0), p(12.0, 9.0), p(8.5, 9.5), p(6.5, 13.5)],
                Color32::TRANSPARENT, // colour-ok: no fill
                st,
            ));
        }
        Icon::Arrow => {
            poly(painter, vec![p(3.0, 13.0), p(13.0, 3.0)], st);
            poly(painter, vec![p(7.0, 3.0), p(13.0, 3.0), p(13.0, 9.0)], st);
        }
        Icon::Shape => {
            painter.rect_stroke(
                Rect::from_min_max(p(2.5, 4.0), p(13.5, 12.0)),
                CornerRadius::same(2),
                st,
                StrokeKind::Middle,
            );
        }
        Icon::Text => {
            poly(painter, vec![p(3.0, 3.0), p(13.0, 3.0)], st);
            poly(painter, vec![p(8.0, 3.0), p(8.0, 13.5)], st);
        }
        Icon::Crop => {
            poly(painter, vec![p(4.5, 1.5), p(4.5, 11.5), p(14.5, 11.5)], st);
            poly(painter, vec![p(1.5, 4.5), p(11.5, 4.5), p(11.5, 14.5)], st);
        }
        Icon::Undo | Icon::Redo => {
            let flip = if icon == Icon::Redo { -1.0 } else { 1.0 };
            let q = |x: f32, y: f32| p(8.0 + (x - 8.0) * flip, y);
            poly(
                painter,
                vec![
                    q(3.0, 6.0),
                    q(10.0, 6.0),
                    q(13.0, 9.0),
                    q(10.0, 12.0),
                    q(6.0, 12.0),
                ],
                st,
            );
            poly(painter, vec![q(6.0, 3.0), q(3.0, 6.0), q(6.0, 9.0)], st);
        }
        Icon::Library | Icon::Grid => {
            for (x, y) in [(2.5, 2.5), (9.0, 2.5), (2.5, 9.0), (9.0, 9.0)] {
                painter.rect_stroke(
                    Rect::from_min_size(p(x, y), vec2(4.5, 4.5) * s),
                    CornerRadius::same(1),
                    st,
                    StrokeKind::Middle,
                );
            }
        }
        Icon::Capture => {
            for (cx, cy, dx, dy) in [
                (2.5, 2.5, 1.0, 1.0),
                (13.5, 2.5, -1.0, 1.0),
                (2.5, 13.5, 1.0, -1.0),
                (13.5, 13.5, -1.0, -1.0),
            ] {
                poly(
                    painter,
                    vec![p(cx, cy + 3.5 * dy), p(cx, cy), p(cx + 3.5 * dx, cy)],
                    st,
                );
            }
            painter.circle_stroke(p(8.0, 8.0), 2.0 * s, st);
        }
        Icon::Copy => {
            painter.rect_stroke(
                Rect::from_min_max(p(5.5, 5.5), p(13.5, 13.5)),
                CornerRadius::same(2),
                st,
                StrokeKind::Middle,
            );
            poly(
                painter,
                vec![
                    p(3.0, 10.5),
                    p(2.5, 10.5),
                    p(2.5, 2.5),
                    p(10.5, 2.5),
                    p(10.5, 3.0),
                ],
                st,
            );
        }
        Icon::Save => {
            painter.rect_stroke(
                Rect::from_min_max(p(2.5, 2.5), p(13.5, 13.5)),
                CornerRadius::same(2),
                st,
                StrokeKind::Middle,
            );
            poly(
                painter,
                vec![p(5.0, 2.5), p(5.0, 6.0), p(11.0, 6.0), p(11.0, 2.5)],
                st,
            );
            poly(
                painter,
                vec![p(5.0, 13.5), p(5.0, 9.5), p(11.0, 9.5), p(11.0, 13.5)],
                st,
            );
        }
        Icon::Export => {
            poly(painter, vec![p(8.0, 11.0), p(8.0, 2.0)], st);
            poly(painter, vec![p(4.5, 5.5), p(8.0, 2.0), p(11.5, 5.5)], st);
            poly(
                painter,
                vec![p(2.5, 10.0), p(2.5, 13.5), p(13.5, 13.5), p(13.5, 10.0)],
                st,
            );
        }
        Icon::Theme => {
            painter.circle_stroke(p(8.0, 8.0), 5.5 * s, st);
            // Half filled: light on one side, dark on the other.
            let half: Vec<Pos2> = (0..=16)
                .map(|i| {
                    let a = std::f32::consts::PI
                        * (-0.5 + f32::from(u8::try_from(i).unwrap_or(0)) / 16.0);
                    p(8.0 + 5.5 * a.cos(), 8.0 + 5.5 * a.sin())
                })
                .collect();
            painter.add(Shape::convex_polygon(half, color, Stroke::NONE));
        }
        Icon::Eye | Icon::EyeOff => {
            let upper: Vec<Pos2> = (0..=12)
                .map(|i| {
                    let t = f32::from(u8::try_from(i).unwrap_or(0)) / 12.0;
                    p(2.0 + 12.0 * t, 8.0 - 4.5 * (std::f32::consts::PI * t).sin())
                })
                .collect();
            let lower: Vec<Pos2> = upper
                .iter()
                .map(|q| pos2(q.x, 2.0 * p(0.0, 8.0).y - q.y))
                .collect();
            poly(painter, upper, st);
            poly(painter, lower, st);
            painter.circle_stroke(p(8.0, 8.0), 2.0 * s, st);
            if icon == Icon::EyeOff {
                poly(painter, vec![p(3.0, 13.0), p(13.0, 3.0)], st);
            }
        }
        Icon::Folder => {
            poly(
                painter,
                vec![
                    p(1.5, 4.0),
                    p(1.5, 13.0),
                    p(14.5, 13.0),
                    p(14.5, 5.5),
                    p(7.5, 5.5),
                    p(6.0, 3.5),
                    p(1.5, 3.5),
                    p(1.5, 4.0),
                ],
                st,
            );
        }
        Icon::Star | Icon::StarFilled => {
            let pts: Vec<Pos2> = (0..10)
                .map(|i| {
                    let a = std::f32::consts::PI
                        * (-0.5 + f32::from(u8::try_from(i).unwrap_or(0)) / 5.0);
                    let r = if i % 2 == 0 { 6.5 } else { 2.8 };
                    p(8.0 + r * a.cos(), 8.5 + r * a.sin())
                })
                .collect();
            if icon == Icon::StarFilled {
                painter.add(Shape::Path(egui::epaint::PathShape::closed_line(
                    pts.clone(),
                    st,
                )));
                // A concave star: fill it as a fan of triangles around the centre.
                let c = p(8.0, 8.5);
                for i in 0..pts.len() {
                    let j = (i + 1) % pts.len();
                    painter.add(Shape::convex_polygon(
                        vec![c, pts[i], pts[j]],
                        color,
                        Stroke::NONE,
                    ));
                }
            } else {
                painter.add(Shape::Path(egui::epaint::PathShape::closed_line(pts, st)));
            }
        }
        Icon::Clock => {
            painter.circle_stroke(p(8.0, 8.0), 6.0 * s, st);
            poly(painter, vec![p(8.0, 4.5), p(8.0, 8.0), p(10.5, 9.5)], st);
        }
        Icon::Trash => {
            poly(painter, vec![p(2.5, 4.0), p(13.5, 4.0)], st);
            poly(
                painter,
                vec![p(6.0, 4.0), p(6.5, 2.0), p(9.5, 2.0), p(10.0, 4.0)],
                st,
            );
            poly(
                painter,
                vec![p(4.0, 4.0), p(4.8, 14.0), p(11.2, 14.0), p(12.0, 4.0)],
                st,
            );
        }
        Icon::Tag => {
            poly(
                painter,
                vec![
                    p(2.0, 2.0),
                    p(8.0, 2.0),
                    p(14.0, 8.0),
                    p(8.0, 14.0),
                    p(2.0, 8.0),
                    p(2.0, 2.0),
                ],
                st,
            );
            painter.circle_filled(p(5.0, 5.0), 1.0 * s, color);
        }
        Icon::Search => {
            painter.circle_stroke(p(7.0, 7.0), 4.5 * s, st);
            poly(painter, vec![p(10.5, 10.5), p(14.0, 14.0)], st);
        }
        Icon::List => {
            for y in [4.0, 8.0, 12.0] {
                painter.circle_filled(p(3.0, y), 0.9 * s, color);
                poly(painter, vec![p(6.0, y), p(14.0, y)], st);
            }
        }
        Icon::Window => {
            painter.rect_stroke(
                Rect::from_min_max(p(2.0, 3.0), p(14.0, 13.0)),
                CornerRadius::same(2),
                st,
                StrokeKind::Middle,
            );
            poly(painter, vec![p(2.0, 6.0), p(14.0, 6.0)], st);
        }
        _ => super::icons::paint(painter, o, s, st, icon),
    }
}

/// A square icon button with an accessible name, highlighted when `selected`.
pub fn icon_button(ui: &mut Ui, icon: Icon, label: &str, size: f32, selected: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let resp = resp.on_hover_text(label);
    resp.widget_info(|| WidgetInfo::selected(Role::Button, ui.is_enabled(), selected, label));
    if ui.is_rect_visible(rect) {
        let t = theme::tokens(ui.ctx().theme());
        let fill = if selected {
            t.accent.gamma_multiply(0.22)
        } else if resp.hovered() && ui.is_enabled() {
            t.surface_2
        } else {
            Color32::TRANSPARENT // colour-ok: no fill
        };
        ui.painter().rect_filled(rect, CornerRadius::same(8), fill);
        let color = if !ui.is_enabled() {
            t.text_muted.gamma_multiply(0.5)
        } else if selected {
            t.accent_text
        } else {
            t.text
        };
        paint_icon(ui.painter(), rect.shrink(size * 0.28), icon, color);
    }
    resp
}

/// A flat button with an icon and a label, like the mock's top bar.
pub fn icon_text_button(ui: &mut Ui, icon: Icon, label: &str, primary: bool) -> Response {
    let t = theme::tokens(ui.ctx().theme());
    let font = egui::FontId::proportional(14.0);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, t.text);
    let size = vec2(16.0 + 8.0 + galley.size().x + 24.0, 32.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), label));
    if ui.is_rect_visible(rect) {
        let (fill, fg) = if primary {
            let f = if resp.hovered() {
                t.accent_hover()
            } else {
                t.accent
            };
            (f, t.on_accent)
        } else if resp.hovered() {
            (t.surface_2, t.text)
        } else {
            (Color32::TRANSPARENT, t.text) // colour-ok: no fill
        };
        ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
        let icon_rect =
            Rect::from_center_size(pos2(rect.left() + 20.0, rect.center().y), Vec2::splat(16.0));
        paint_icon(ui.painter(), icon_rect, icon, fg);
        ui.painter().galley_with_override_text_color(
            pos2(rect.left() + 36.0, rect.center().y - galley.size().y / 2.0),
            galley,
            fg,
        );
    }
    resp
}

/// A row of mutually exclusive options. Returns the index clicked this frame.
pub fn segmented(ui: &mut Ui, id: &str, options: &[&str], selected: usize) -> Option<usize> {
    let t = theme::tokens(ui.ctx().theme());
    let font = egui::FontId::proportional(13.0);
    let widths: Vec<f32> = options
        .iter()
        .map(|o| {
            ui.painter()
                .layout_no_wrap((*o).to_owned(), font.clone(), t.text)
                .size()
                .x
                + 20.0
        })
        .collect();
    let total = vec2(widths.iter().sum::<f32>() + 4.0, 30.0);
    let (outer, _) = ui.allocate_exact_size(total, Sense::hover());
    ui.painter()
        .rect_filled(outer, CornerRadius::same(6), t.surface_2);
    let mut x = outer.left() + 2.0;
    let mut clicked = None;
    for (i, (label, w)) in options.iter().zip(&widths).enumerate() {
        let r = Rect::from_min_size(pos2(x, outer.top() + 2.0), vec2(*w, total.y - 4.0));
        x += w;
        let resp = ui.interact(r, ui.scope_id().with((id, i)), Sense::click());
        resp.widget_info(|| WidgetInfo::selected(Role::RadioButton, true, i == selected, *label));
        if i == selected {
            ui.painter()
                .rect_filled(r, CornerRadius::same(5), t.surface);
            ui.painter().rect_stroke(
                r,
                CornerRadius::same(5),
                Stroke::new(1.0, t.border),
                StrokeKind::Inside,
            );
        }
        let color = if i == selected { t.text } else { t.text_muted };
        ui.painter().text(
            r.center(),
            egui::Align2::CENTER_CENTER,
            label,
            font.clone(),
            color,
        );
        if resp.clicked() {
            clicked = Some(i);
        }
    }
    clicked
}

/// An iOS-style on/off switch. Returns true when toggled this frame.
pub fn toggle(ui: &mut Ui, label: &str, on: &mut bool) -> bool {
    let t = theme::tokens(ui.ctx().theme());
    let size = vec2(34.0, 20.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    resp.widget_info(|| WidgetInfo::selected(Role::Switch, true, *on, label));
    if resp.clicked() {
        *on = !*on;
    }
    let how_on = ui.ctx().animate_bool_responsive(resp.id, *on);
    let fill = if *on { t.accent } else { t.control_off };
    ui.painter().rect_filled(rect, CornerRadius::same(10), fill);
    let x = egui::lerp(rect.left() + 10.0..=rect.right() - 10.0, how_on);
    ui.painter()
        .circle_filled(pos2(x, rect.center().y), 7.0, t.handle_fill);
    resp.clicked()
}

/// A round colour swatch; ringed in the accent colour when selected. `None` paints "no colour".
pub fn swatch(ui: &mut Ui, color: Option<Color32>, label: &str, selected: bool) -> Response {
    let t = theme::tokens(ui.ctx().theme());
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::click());
    let resp = resp.on_hover_text(label);
    resp.widget_info(|| WidgetInfo::selected(Role::RadioButton, true, selected, label));
    let c = rect.center();
    if selected {
        ui.painter()
            .circle_stroke(c, 11.5, Stroke::new(2.0, t.accent));
    }
    if let Some(col) = color {
        ui.painter().circle_filled(c, 8.5, col);
        ui.painter()
            .circle_stroke(c, 8.5, Stroke::new(1.0, t.border));
    } else {
        ui.painter()
            .circle_stroke(c, 8.5, Stroke::new(1.0, t.text_muted));
        ui.painter().line_segment(
            [c + vec2(-6.0, 6.0), c + vec2(6.0, -6.0)],
            Stroke::new(1.5, t.danger),
        );
    }
    resp
}
