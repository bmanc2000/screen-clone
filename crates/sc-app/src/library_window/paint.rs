//! Painting helpers: thumbnails, chips, buttons, cards and list rows.

use eframe::egui::{
    self, Color32, CornerRadius, Rect, Sense, Stroke, StrokeKind, TextureHandle, Ui, pos2, vec2,
};
use jiff::ZonedDateTime as Zoned;
use sc_library::Entry;

use super::filter::{human_size, short_time};
use super::{CARD_TEXT, CARD_THUMB};
use crate::editor::widgets::{Icon, paint_icon};
use crate::theme::Tokens;

/// The largest rect with `aspect` (w / h) centred in `r`.
pub(super) fn contain(r: Rect, aspect: f32) -> Rect {
    let size = if r.width() / r.height() > aspect {
        vec2(r.height() * aspect, r.height())
    } else {
        vec2(r.width(), r.width() / aspect)
    };
    Rect::from_center_size(r.center(), size)
}

/// Texture coordinates that crop an image of `aspect` to fill a rect of `target` aspect.
fn cover_uv(aspect: f32, target: f32) -> Rect {
    if aspect > target {
        let w = target / aspect;
        Rect::from_min_max(pos2((1.0 - w) / 2.0, 0.0), pos2(f32::midpoint(1.0, w), 1.0))
    } else {
        // Keep the top of tall captures: that is where titles are.
        let h = aspect / target;
        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, h))
    }
}

pub(super) fn section(ui: &mut Ui, t: &Tokens, title: &str) {
    crate::theme::section_header(ui, t, title);
}

/// A sidebar row: icon, label and count, highlighted when selected.
pub(super) fn nav_item(
    ui: &mut Ui,
    t: &Tokens,
    icon: Icon,
    label: &str,
    count: usize,
    selected: bool,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, label));
    let fill = if selected {
        t.accent.gamma_multiply(0.18)
    } else if resp.hovered() {
        t.surface_2
    } else {
        Color32::TRANSPARENT // colour-ok: no fill
    };
    ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
    let fg = if selected { t.accent_text } else { t.text };
    paint_icon(
        ui.painter(),
        Rect::from_center_size(pos2(rect.left() + 18.0, rect.center().y), vec2(16.0, 16.0)),
        icon,
        if selected {
            t.accent_text
        } else {
            t.text_muted
        },
    );
    let count_text = count.to_string();
    let count_galley =
        ui.painter()
            .layout_no_wrap(count_text, egui::FontId::proportional(13.0), t.text_muted);
    let max_label = rect.width() - 36.0 - count_galley.size().x - 16.0;
    let galley = ui.painter().layout(
        label.to_owned(),
        egui::FontId::proportional(14.0),
        fg,
        max_label.max(10.0),
    );
    ui.painter()
        .galley(pos2(rect.left() + 36.0, rect.center().y - 9.0), galley, fg);
    ui.painter().galley(
        pos2(
            rect.right() - 10.0 - count_galley.size().x,
            rect.center().y - count_galley.size().y / 2.0,
        ),
        count_galley,
        t.text_muted,
    );
    resp
}

/// A tag chip. When `removable`, hovering shows a cross and clicking it removes the tag.
pub(super) fn chip(ui: &mut Ui, t: &Tokens, tag: &str, removable: bool) -> egui::Response {
    let font = egui::FontId::proportional(12.0);
    let galley = ui.painter().layout_no_wrap(tag.to_owned(), font, t.text);
    let extra = if removable { 16.0 } else { 0.0 };
    let size = vec2(galley.size().x + 16.0 + extra, 22.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = if removable {
        resp.on_hover_text(format!("Remove the tag {tag}"))
    } else {
        resp
    };
    resp.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Remove tag {tag}"))
    });
    ui.painter()
        .rect_filled(rect, CornerRadius::same(11), t.surface_2);
    ui.painter().galley(
        pos2(rect.left() + 8.0, rect.center().y - galley.size().y / 2.0),
        galley,
        t.text,
    );
    if removable {
        let c = pos2(rect.right() - 11.0, rect.center().y);
        let color = if resp.hovered() {
            t.danger
        } else {
            t.text_muted
        };
        let s = Stroke::new(1.2, color);
        ui.painter()
            .line_segment([c + vec2(-3.0, -3.0), c + vec2(3.0, 3.0)], s);
        ui.painter()
            .line_segment([c + vec2(-3.0, 3.0), c + vec2(3.0, -3.0)], s);
    }
    resp
}

pub(super) fn add_chip(ui: &mut Ui, t: &Tokens) -> egui::Response {
    let font = egui::FontId::proportional(12.0);
    let galley = ui
        .painter()
        .layout_no_wrap("+ Tag".to_owned(), font, t.text_muted);
    let (rect, resp) = ui.allocate_exact_size(vec2(galley.size().x + 20.0, 22.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Add tag"));
    let color = if resp.hovered() { t.accent } else { t.border };
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(11),
        Stroke::new(1.0, color),
        StrokeKind::Inside,
    );
    ui.painter().galley(
        pos2(rect.left() + 10.0, rect.center().y - galley.size().y / 2.0),
        galley,
        t.text_muted,
    );
    resp
}

/// A full-width accent button.
pub(super) fn primary_button(ui: &mut Ui, t: &Tokens, label: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    let fill = if resp.hovered() {
        t.accent_hover()
    } else {
        t.accent
    };
    ui.painter().rect_filled(rect, CornerRadius::same(8), fill);
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::proportional(14.0),
        t.on_accent,
    );
    resp
}

/// An outlined button of a given width.
pub(super) fn button(ui: &mut Ui, t: &Tokens, label: &str, width: f32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 36.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    let fill = if resp.hovered() {
        t.surface_2
    } else {
        Color32::TRANSPARENT // colour-ok: no fill
    };
    ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(6),
        Stroke::new(1.0, t.border),
        StrokeKind::Inside,
    );
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::proportional(14.0),
        t.text,
    );
    resp
}

fn paint_thumb(ui: &Ui, t: &Tokens, rect: Rect, tex: Option<&TextureHandle>, round: CornerRadius) {
    ui.painter().rect_filled(rect, round, t.surface_2);
    if let Some(tex) = tex {
        #[allow(clippy::cast_precision_loss)]
        let aspect = tex.resolution()[0] as f32 / tex.resolution()[1].max(1) as f32;
        let uv = cover_uv(aspect, rect.width() / rect.height());
        ui.painter().add(egui::Shape::Rect(
            egui::epaint::RectShape::filled(rect, round, Color32::WHITE).with_texture(tex.id(), uv), // colour-ok: image tint meaning "no tint"
        ));
    }
}

/// Tag chips laid out from `x` along a row at `y`, clipped to `max_x`.
#[allow(clippy::many_single_char_names)]
fn paint_tags(ui: &Ui, t: &Tokens, tags: &[String], x: f32, y: f32, max_x: f32) {
    let mut x = x;
    for tag in tags {
        let galley =
            ui.painter()
                .layout_no_wrap(tag.clone(), egui::FontId::proportional(11.0), t.text);
        let w = galley.size().x + 14.0;
        if x + w > max_x {
            break;
        }
        let r = Rect::from_min_size(pos2(x, y), vec2(w, 18.0));
        ui.painter()
            .rect_filled(r, CornerRadius::same(9), t.surface_2);
        ui.painter().galley(
            pos2(r.left() + 7.0, r.center().y - galley.size().y / 2.0),
            galley,
            t.text,
        );
        x += w + 6.0;
    }
}

pub(super) fn card(
    ui: &mut Ui,
    t: &Tokens,
    e: &Entry,
    tex: Option<&TextureHandle>,
    selected: bool,
    width: f32,
    now: &Zoned,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, CARD_THUMB + CARD_TEXT), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, e.title()));
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    let round = CornerRadius::same(8);
    ui.painter().rect_filled(rect, round, t.surface);
    let thumb = Rect::from_min_size(rect.min, vec2(width, CARD_THUMB));
    paint_thumb(
        ui,
        t,
        thumb,
        tex,
        CornerRadius {
            nw: 8,
            ne: 8,
            sw: 0,
            se: 0,
        },
    );
    let x = rect.left() + 12.0;
    let max_w = width - 24.0;
    let title = ui.painter().layout_no_wrap(
        e.title().to_owned(),
        egui::FontId::proportional(14.0),
        t.text,
    );
    let mut y = thumb.bottom() + 10.0;
    ui.painter()
        .with_clip_rect(Rect::from_min_size(pos2(x, y), vec2(max_w, 20.0)))
        .galley(pos2(x, y), title, t.text);
    y += 22.0;
    let sub = if e.app.is_empty() {
        short_time(e.captured_at, now)
    } else {
        format!("{} · {}", e.app, short_time(e.captured_at, now))
    };
    let sub = ui
        .painter()
        .layout_no_wrap(sub, egui::FontId::proportional(12.0), t.text_muted);
    ui.painter()
        .with_clip_rect(Rect::from_min_size(pos2(x, y), vec2(max_w, 18.0)))
        .galley(pos2(x, y), sub, t.text_muted);
    y += 22.0;
    paint_tags(ui, t, &e.tags, x, y, rect.right() - 12.0);
    let (stroke, color) = if selected {
        (2.0, t.accent)
    } else if resp.hovered() {
        (1.0, t.text_muted)
    } else {
        (1.0, t.border)
    };
    ui.painter()
        .rect_stroke(rect, round, Stroke::new(stroke, color), StrokeKind::Inside);
    resp
}

pub(super) fn list_row(
    ui: &mut Ui,
    t: &Tokens,
    e: &Entry,
    tex: Option<&TextureHandle>,
    selected: bool,
    now: &Zoned,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 56.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, e.title()));
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    let fill = if selected {
        t.accent.gamma_multiply(0.14)
    } else if resp.hovered() {
        t.surface_2
    } else {
        Color32::TRANSPARENT // colour-ok: no fill
    };
    ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
    let thumb = Rect::from_min_size(rect.min + vec2(8.0, 6.0), vec2(72.0, 44.0));
    paint_thumb(ui, t, thumb, tex, CornerRadius::same(4));
    let x = thumb.right() + 14.0;
    let right_cols = 300.0;
    let max_w = (rect.right() - right_cols - x).max(60.0);
    let clip = |h: f32, y: f32| Rect::from_min_size(pos2(x, y), vec2(max_w, h));
    let title = ui.painter().layout_no_wrap(
        e.title().to_owned(),
        egui::FontId::proportional(14.0),
        t.text,
    );
    ui.painter()
        .with_clip_rect(clip(20.0, rect.top() + 9.0))
        .galley(pos2(x, rect.top() + 9.0), title, t.text);
    let sub = if e.app.is_empty() {
        e.name.clone()
    } else {
        format!("{} · {}", e.app, e.name)
    };
    let sub = ui
        .painter()
        .layout_no_wrap(sub, egui::FontId::proportional(12.0), t.text_muted);
    ui.painter()
        .with_clip_rect(clip(18.0, rect.top() + 30.0))
        .galley(pos2(x, rect.top() + 30.0), sub, t.text_muted);
    let rx = rect.right() - right_cols;
    ui.painter().text(
        pos2(rx, rect.center().y),
        egui::Align2::LEFT_CENTER,
        short_time(e.captured_at, now),
        egui::FontId::proportional(12.0),
        t.text_muted,
    );
    ui.painter().text(
        pos2(rx + 90.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        human_size(e.file_size),
        egui::FontId::proportional(12.0),
        t.text_muted,
    );
    paint_tags(
        ui,
        t,
        &e.tags,
        rx + 160.0,
        rect.center().y - 9.0,
        rect.right() - 8.0,
    );
    resp
}
