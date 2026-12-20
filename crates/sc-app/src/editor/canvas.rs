//! The canvas: pointer input, rendering the layers, the crop overlay and the inline text box.

use eframe::egui::{
    self, Color32, ColorImage, CornerRadius, Key, PointerButton, Pos2, Rect, Sense, Stroke,
    StrokeKind, TextureOptions, Ui, Vec2, pos2, vec2,
};
use sc_core::{Object, Style};
use sc_render::{FontBook, PixelRect};

use super::state::{EditorState, Handle, Tool};
use super::view::Mapping;
use super::{Editor, Layer, Layers, STATUS_TTL, c32};
use crate::theme;

impl Editor {
    #[allow(clippy::too_many_lines)] // input, then painting, in frame order
    pub(super) fn canvas(&mut self, ui: &mut Ui) {
        let t = *theme::tokens(ui.ctx().theme());
        let area = ui.max_rect();
        let Some(open) = &mut self.open else { return };
        let shown = super::view::rect(open.state.shown_rect());
        let ppp = ui.ctx().pixels_per_point();
        let mut m = self.view.mapping(area, shown, ppp);
        let resp = ui.interact(area, ui.scope_id().with("canvas"), Sense::click_and_drag());

        // Zoom (Ctrl+wheel, pinch) and scroll-to-pan.
        if resp.hovered() {
            let (zoom, scroll, hover) = ui.input(|i| {
                (
                    i.zoom_delta(),
                    i.smooth_scroll_delta(),
                    i.pointer.hover_pos(),
                )
            });
            if (zoom - 1.0).abs() > f32::EPSILON
                && let Some(h) = hover
            {
                self.view.zoom_at(&m, zoom, h);
            } else if scroll != Vec2::ZERO {
                self.view.pan_by(scroll);
            }
            m = self.view.mapping(area, shown, ppp);
        }

        // Pointer: Space+drag or middle-drag pans; otherwise the tool handles it.
        let (pressed, released, space, latest) = ui.input(|i| {
            (
                i.pointer.primary_pressed(),
                i.pointer.primary_released(),
                i.key_down(Key::Space),
                i.pointer.latest_pos(),
            )
        });
        let panning = resp.dragged_by(PointerButton::Middle)
            || (space && resp.dragged_by(PointerButton::Primary));
        if panning {
            self.view.pan_by(resp.drag_delta());
            m = self.view.mapping(area, shown, ppp);
        } else if !space {
            let doc_at = |p: Pos2| super::view::point(m.to_doc(p));
            if pressed
                && resp.hovered()
                && let Some(p) = ui.input(|i| i.pointer.press_origin())
            {
                open.state.pointer_down(doc_at(p), m.px());
                if let Some(at) = open.state.take_pick() {
                    let color = pixel_at(&open.image, at);
                    open.state.apply_pick(color);
                }
            }
            if resp.dragged_by(PointerButton::Primary)
                && let Some(p) = latest
            {
                open.state.pointer_drag(doc_at(p), m.px());
            }
            if released {
                open.state.pointer_up();
            }
            if resp.double_clicked()
                && let Some(p) = latest
            {
                open.state.double_click(doc_at(p), m.px());
            }
        }
        self.mapping = Some(m);
        if space || panning {
            ui.ctx().set_cursor_icon(if panning {
                egui::CursorIcon::Grabbing
            } else {
                egui::CursorIcon::Grab
            });
        } else if (open.state.tool().draws_by_drag()
            || matches!(
                open.state.tool(),
                Tool::Crop | Tool::Pen | Tool::Step | Tool::Picker
            ))
            && resp.hovered()
        {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
        } else if open.state.tool() == Tool::Text && resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
        }

        // Paint: backdrop, image, annotations, selection, crop.
        let painter = ui.painter_at(area);
        let img_rect = m.rect_to_screen(shown);
        let shadow = egui::Shadow {
            offset: [0, 6],
            blur: 24,
            spread: 0,
            color: Color32::from_black_alpha(if ui.ctx().theme() == egui::Theme::Dark {
                140
            } else {
                50
            }),
        };
        painter.add(shadow.as_shape(img_rect, CornerRadius::same(2)));
        let canvas_size = open.state.doc().canvas;
        #[allow(clippy::cast_precision_loss)]
        let (cw, ch) = (canvas_size.width as f32, canvas_size.height as f32);
        let uv = Rect::from_min_max(
            pos2(shown.min.x / cw, shown.min.y / ch),
            pos2(shown.max.x / cw, shown.max.y / ch),
        );
        painter.image(open.base.id(), img_rect, uv, Color32::WHITE);
        // Slider drags change the selection without a canvas gesture; treat it as active then.
        let active = open.state.active_object().or_else(|| {
            ui.input(|i| i.pointer.any_down())
                .then(|| open.state.selected().map(|o| o.id))
                .flatten()
        });
        if let Some(pixels) = &open.pixels {
            refresh_layers(
                &mut self.layers,
                ui.ctx(),
                &open.state,
                (pixels, &open.patches),
                &self.fonts,
                layer_scale(m.physical_zoom()),
                active,
            );
        }
        for layer in [&self.layers.static_layer, &self.layers.active]
            .into_iter()
            .flatten()
        {
            painter.with_clip_rect(img_rect.intersect(area)).image(
                layer.texture.id(),
                m.rect_to_screen(layer.area),
                Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }

        if open.state.tool() == Tool::Crop {
            self.frame_preview = None;
        } else {
            super::frame::refresh_preview(
                &mut self.frame_preview,
                ui.ctx(),
                &open.state,
                m.physical_zoom(),
                t.bg,
            );
            if let Some(f) = &self.frame_preview {
                f.paint(&painter, img_rect, open.state.doc().scaled_size().width);
            }
        }
        if let Some((points, style)) = open.state.pen_preview() {
            let pts: Vec<Pos2> = points
                .iter()
                .map(|p| m.to_screen(super::view::pos(*p)))
                .collect();
            let width = (style.stroke_width * m.zoom).max(1.0);
            painter.add(egui::Shape::line(
                pts,
                Stroke::new(width, c32(style.stroke).gamma_multiply(style.opacity)),
            ));
        }
        if let Some(r) = open.state.callout_draft() {
            painter.rect_stroke(
                m.rect_to_screen(super::view::rect(r)),
                CornerRadius::same(6),
                Stroke::new(1.5, t.accent),
                StrokeKind::Middle,
            );
        }

        if open.state.tool() == Tool::Crop {
            let keep = open
                .state
                .crop_draft()
                .map_or(img_rect, |r| m.rect_to_screen(super::view::rect(r)));
            let dim = Color32::from_black_alpha(140);
            for r in [
                Rect::from_min_max(img_rect.min, pos2(img_rect.max.x, keep.min.y)),
                Rect::from_min_max(pos2(img_rect.min.x, keep.max.y), img_rect.max),
                Rect::from_min_max(
                    pos2(img_rect.min.x, keep.min.y),
                    pos2(keep.min.x, keep.max.y),
                ),
                Rect::from_min_max(
                    pos2(keep.max.x, keep.min.y),
                    pos2(img_rect.max.x, keep.max.y),
                ),
            ] {
                if r.is_positive() {
                    painter.rect_filled(r, CornerRadius::ZERO, dim);
                }
            }
            if open.state.crop_draft().is_some() {
                painter.rect_stroke(
                    keep,
                    CornerRadius::ZERO,
                    Stroke::new(1.5, Color32::WHITE),
                    StrokeKind::Outside,
                );
            }
        }

        if let Some(o) = open.state.selected() {
            let tight = m
                .rect_to_screen(super::view::rect(o.bounds()))
                .expand(o.style.stroke_width * m.zoom / 2.0 + 3.0);
            let handles = if o.locked {
                Vec::new()
            } else {
                super::state::handles(o)
            };
            let is_line = handles.iter().any(|(h, _)| matches!(h, Handle::Start));
            if !is_line {
                painter.rect_stroke(
                    tight,
                    CornerRadius::ZERO,
                    Stroke::new(1.0, t.accent),
                    StrokeKind::Middle,
                );
            }
            for (h, at) in handles {
                let c = m.to_screen(super::view::pos(at));
                if matches!(h, Handle::Box { .. }) {
                    let r = Rect::from_center_size(c, Vec2::splat(8.0));
                    painter.rect_filled(r, CornerRadius::same(1), Color32::WHITE);
                    painter.rect_stroke(
                        r,
                        CornerRadius::same(1),
                        Stroke::new(1.5, t.accent),
                        StrokeKind::Middle,
                    );
                } else {
                    painter.circle_filled(c, 5.0, Color32::WHITE);
                    painter.circle_stroke(c, 5.0, Stroke::new(1.5, t.accent));
                }
            }
        }

        self.text_overlay(ui, &m);

        if let Some(msg) = self.open.as_mut().and_then(|o| o.state.take_notice()) {
            self.set_status(msg);
        }
        if let Some((msg, at)) = &self.status {
            if at.elapsed() < STATUS_TTL {
                let galley =
                    painter.layout_no_wrap(msg.clone(), egui::FontId::proportional(13.0), t.text);
                let r = Rect::from_min_size(
                    pos2(
                        area.left() + 16.0,
                        area.bottom() - 16.0 - galley.size().y - 10.0,
                    ),
                    galley.size() + vec2(20.0, 10.0),
                );
                painter.rect_filled(r, CornerRadius::same(6), t.surface_2);
                painter.rect_stroke(
                    r,
                    CornerRadius::same(6),
                    Stroke::new(1.0, t.border),
                    StrokeKind::Inside,
                );
                painter.galley(r.min + vec2(10.0, 5.0), galley, t.text);
                ui.ctx()
                    .request_repaint_after(STATUS_TTL.saturating_sub(at.elapsed()));
            } else {
                self.status = None;
            }
        }
    }

    /// The inline text box for the text being typed.
    fn text_overlay(&mut self, ui: &mut Ui, m: &Mapping) {
        let Some(open) = &mut self.open else { return };
        let Some((style, text, rect, pad, callout)) = open.state.text_edit().map(|t| {
            (
                t.style.clone(),
                t.text.clone(),
                t.rect,
                t.padding(),
                t.tail.is_some(),
            )
        }) else {
            self.focused_text = None;
            return;
        };
        let h = if callout {
            // Measured with the callout's own font, so a larger size does not spill out.
            super::state::callout_height(&open.state.measurer(), &style, &text, rect.width)
                .max(rect.height)
        } else {
            open.state.measure(&style, &text, rect.width).1
        };
        let doc_rect = egui::Rect::from_min_size(
            pos2(rect.x, rect.y),
            vec2(rect.width, h.max(style.font_size)),
        );
        let r = m.rect_to_screen(doc_rect);
        if style.fill.a > 0 {
            ui.painter()
                .rect_filled(r, CornerRadius::same(6), c32(style.fill));
        }
        ui.painter().rect_stroke(
            r.expand(2.0),
            CornerRadius::same(2),
            Stroke::new(1.0, theme::tokens(ui.ctx().theme()).accent),
            StrokeKind::Outside,
        );
        // Type in the same font file the renderer uses, so glyphs and line breaks match.
        let family = text_family(ui.ctx(), &self.fonts, &mut self.egui_fonts, &style);
        let font = egui::FontId::new((style.font_size * m.zoom).max(4.0), family);
        #[allow(clippy::cast_possible_truncation)] // clamped to i8's range
        let margin = (pad * m.zoom).round().clamp(0.0, 127.0) as i8;
        let Some(te) = open.state.text_edit_mut() else {
            return;
        };
        let edit = egui::TextEdit::multiline(&mut te.text)
            .font(font)
            .text_color(c32(style.stroke))
            .frame(egui::Frame::NONE)
            .margin(egui::Margin::same(margin))
            .desired_width(r.width())
            .desired_rows(1);
        let id = te.id;
        let resp = ui.put(r, edit);
        ui.ctx()
            .accesskit_node_builder(resp.id, |b| b.set_label("Annotation text"));
        if self.focused_text != Some(id) {
            self.focused_text = Some(id);
            self.focus_settling = true;
        }
        if self.focus_settling {
            // The click that opened the box ends on the canvas, and egui moves focus away
            // on that release; keep claiming focus until the click is over.
            resp.request_focus();
            if !ui.input(|i| i.pointer.any_down() || i.pointer.any_released()) {
                self.focus_settling = false;
            }
        } else if resp.lost_focus() {
            open.state.commit_text();
            self.focused_text = None;
        }
    }
}

/// The colour of the base pixel under `p` (opaque).
fn pixel_at(img: &image::RgbaImage, at: sc_core::Point) -> sc_core::Color {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let (px, py) = (at.x.floor().max(0.0) as u32, at.y.floor().max(0.0) as u32);
    let (width, height) = img.dimensions();
    if width == 0 || height == 0 {
        return sc_core::Color::BLACK;
    }
    let [red, green, blue, _] = img.get_pixel(px.min(width - 1), py.min(height - 1)).0;
    sc_core::Color::rgb(red, green, blue)
}

/// The egui font family holding the same font file `sc-render` uses for `style`. A font is
/// registered with egui the first time it is needed and is usable from the next frame; until
/// then the default proportional font stands in.
fn text_family(
    ctx: &egui::Context,
    fonts: &FontBook,
    registered: &mut std::collections::HashSet<String>,
    style: &Style,
) -> egui::FontFamily {
    let name = fonts.font_name(&style.font_family, style.bold);
    let family = egui::FontFamily::Name(name.as_str().into());
    if !registered.contains(&name) {
        // Copy the font only once, the first time it is needed.
        let (_, bytes) = fonts.font_file(&style.font_family, style.bold);
        registered.insert(name.clone());
        ctx.add_font(egui::epaint::text::FontInsert::new(
            &name,
            egui::FontData::from_owned(bytes),
            vec![egui::epaint::text::InsertFontFamily {
                family: family.clone(),
                priority: egui::epaint::text::FontPriority::Highest,
            }],
        ));
    }
    if ctx.fonts(|f| f.families().contains(&family)) {
        family
    } else {
        egui::FontFamily::Proportional
    }
}

/// Layer resolution, in output pixels per document pixel: screen resolution when zoomed out
/// (rounded up to 1/32 so window resizes do not re-render every frame), never above 1:1.
fn layer_scale(physical_zoom: f32) -> f32 {
    ((physical_zoom * 32.0).ceil() / 32.0).clamp(1.0 / 32.0, 1.0)
}

/// Re-renders whichever layers are out of date; see [`Layers`].
fn refresh_layers(
    layers: &mut Layers,
    ctx: &egui::Context,
    st: &EditorState,
    (pixels, patches): (&sc_render::Pixmap, &sc_render::Patches),
    fonts: &FontBook,
    scale: f32,
    active: Option<sc_core::ObjectId>,
) {
    let skip = st.text_edit().map(|t| t.id);
    let doc = st.doc();
    let (w, h) = (doc.canvas.width, doc.canvas.height);
    let scale_key = scale.to_bits();
    let in_static = |o: &Object| !o.hidden && Some(o.id) != skip && Some(o.id) != active;

    // A magnifier in the static layer samples the base through the visible blurs, so while it
    // is there the blur set (including one being dragged) is part of the key.
    let has_magnifier = doc
        .objects
        .iter()
        .any(|o| in_static(o) && matches!(o.kind, sc_core::ObjectKind::Magnify { .. }));
    let blurs: Vec<Object> = if has_magnifier {
        doc.objects
            .iter()
            .filter(|o| !o.hidden && matches!(o.kind, sc_core::ObjectKind::Blur { .. }))
            .cloned()
            .collect()
    } else {
        Vec::new()
    };
    let fresh = layers.static_key.as_ref().is_some_and(|(objs, b, k)| {
        *k == scale_key
            && *b == blurs
            && objs.iter().eq(doc.objects.iter().filter(|o| in_static(o)))
    });
    if !fresh {
        let objs: Vec<Object> = doc
            .objects
            .iter()
            .filter(|o| in_static(o))
            .cloned()
            .collect();
        let area = objs
            .iter()
            .map(sc_render::paint_bounds)
            .reduce(|a, b| a.union(&b))
            .and_then(|r| PixelRect::covering(r, w, h));
        let old = layers.static_layer.take();
        layers.static_layer = area.and_then(|a| {
            let scale = fit_scale(a, scale, max_texture(ctx));
            let pm = sc_render::render_region(doc, pixels, a, scale, fonts, patches, &in_static)?;
            upload(ctx, "editor-static", old, &pm, a, scale)
        });
        layers.static_key = Some((objs, blurs, scale_key));
    }

    let Some(o) = active.and_then(|id| doc.object(id)).filter(|o| !o.hidden) else {
        layers.active = None;
        layers.active_key = None;
        return;
    };
    let key = (st.revision(), scale_key, o.id, skip);
    if layers.active_key == Some(key) {
        return;
    }
    // Everything overlapping the active object is drawn in z-order, so stacking and blend
    // modes stay right while it moves.
    let all = |x: &Object| !x.hidden && Some(x.id) != skip;
    let old = layers.active.take();
    layers.active = PixelRect::covering(sc_render::paint_bounds(o), w, h).and_then(|a| {
        let scale = fit_scale(a, scale, max_texture(ctx));
        let pm = sc_render::render_region(doc, pixels, a, scale, fonts, patches, &all)?;
        upload(ctx, "editor-active", old, &pm, a, scale)
    });
    layers.active_key = Some(key);
}

/// The GPU's largest texture side.
fn max_texture(ctx: &egui::Context) -> usize {
    ctx.input(|i| i.max_texture_side)
}

/// `scale`, lowered if needed so a layer covering `area` fits a texture of `max` pixels. A
/// layer is drawn smaller rather than dropped: a dropped layer would hide every blur in it.
fn fit_scale(area: PixelRect, scale: f32, max: usize) -> f32 {
    #[allow(clippy::cast_precision_loss)]
    let big = area.width.max(area.height) as f32;
    #[allow(clippy::cast_precision_loss)]
    let limit = max.saturating_sub(2).max(1) as f32 / big.max(1.0);
    if limit < scale {
        tracing::warn!(
            ?area,
            max,
            scale = limit,
            "annotation layer drawn smaller to fit the GPU texture limit"
        );
        limit
    } else {
        scale
    }
}

/// Puts a rendered tile into a texture, reusing `old`'s texture when there is one.
fn upload(
    ctx: &egui::Context,
    name: &str,
    old: Option<Layer>,
    pm: &sc_render::Pixmap,
    area: PixelRect,
    scale: f32,
) -> Option<Layer> {
    let max = ctx.input(|i| i.max_texture_side);
    let size = [pm.width() as usize, pm.height() as usize];
    if size[0] > max || size[1] > max {
        tracing::warn!(
            ?area,
            max,
            "annotation layer exceeds the GPU texture limit; not drawn (fit_scale should prevent this)"
        );
        return None;
    }
    let image = ColorImage::from_rgba_premultiplied(size, pm.data());
    #[allow(clippy::cast_precision_loss)]
    // The tile's pixel size is rounded up, so it covers size / scale document pixels, a little
    // more than `area`; drawing it over exactly `area` would stretch it.
    let rect = Rect::from_min_size(
        pos2(area.x as f32, area.y as f32),
        vec2(pm.width() as f32 / scale, pm.height() as f32 / scale),
    );
    Some(match old {
        Some(mut l) => {
            l.texture.set(image, TextureOptions::LINEAR);
            l.area = rect;
            l
        }
        None => Layer {
            texture: ctx.load_texture(name, image, TextureOptions::LINEAR),
            area: rect,
        },
    })
}

#[cfg(test)]
mod layer_tests {
    use super::*;

    #[test]
    fn oversized_layers_are_scaled_down_not_dropped() {
        let area = PixelRect {
            x: 0,
            y: 0,
            width: 20_000,
            height: 500,
        };
        let s = fit_scale(area, 1.0, 8192);
        assert!(s < 1.0 && 20_000.0 * s <= 8192.0);
        let small = PixelRect { width: 100, ..area };
        assert!((fit_scale(small, 0.5, 8192) - 0.5).abs() < f32::EPSILON);
    }
}
