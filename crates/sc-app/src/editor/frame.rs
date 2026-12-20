//! The "Image size and effects" window (Ctrl+Alt+I): output size, canvas padding, border,
//! torn edge and shadow, and the canvas preview of those effects around the image.

use eframe::egui::{
    self, Color32, ColorImage, Pos2, Rect, TextureHandle, TextureOptions, Ui, pos2, vec2,
};
use sc_core::effects::{
    self, MAX_BORDER, MAX_OUTPUT_SIDE, MAX_PADDING, MAX_SHADOW_BLUR, MAX_SHADOW_OFFSET,
    MAX_TORN_DEPTH, SCALE_RANGE,
};
use sc_core::{Border, Color, Document, Effects, Padding, Shadow, TornEdge};

use super::state::{EditorState, SWATCHES};
use super::widgets::{swatch, toggle};
use super::{Editor, c32, same_rgb};

/// The rendered effects preview and what it was rendered from.
pub struct FramePreview {
    key: (Effects, u32, u32, u32, [u8; 3]),
    texture: TextureHandle,
    /// Overlay size in its own pixels, and where the image's top-left sits in it.
    size: (u32, u32),
    origin: (u32, u32),
    /// Overlay pixels per output pixel.
    k: f32,
}

impl Editor {
    /// Shows the window while it is open.
    pub(super) fn frame_window(&mut self, ctx: &egui::Context) {
        if !self.frame_open {
            return;
        }
        let Some(open) = &mut self.open else {
            self.frame_open = false;
            return;
        };
        let mut keep_open = true;
        egui::Window::new("Image size and effects")
            .open(&mut keep_open)
            .resizable(false)
            .default_width(300.0)
            .show(ctx, |ui| frame_controls(ui, &mut open.state));
        self.frame_open = keep_open;
    }
}

/// True when exporting `doc`'s whole canvas at `scale` with `fx` stays within the output limits
/// (the same test as `Document::frame_is_valid`).
fn scale_fits(doc: &Document, fx: &Effects, scale: f32) -> bool {
    if scale <= 1.0 && fx.is_none() {
        return true;
    }
    let [top, right, bottom, left] = fx.margins();
    effects::output_fits(
        u64::from(effects::scaled(doc.canvas.width, scale)) + u64::from(left) + u64::from(right),
        u64::from(effects::scaled(doc.canvas.height, scale)) + u64::from(top) + u64::from(bottom),
    )
}

/// The scale that makes the visible area `w` pixels wide, within the allowed range and the
/// output limits of the whole canvas with the effects' margins.
fn scale_for_width(doc: &Document, fx: &Effects, w: f32) -> f32 {
    let (_, _, vw, _) = doc.visible_pixels();
    #[allow(clippy::cast_precision_loss)]
    let want = (w / vw.max(1) as f32).clamp(*SCALE_RANGE.start(), *SCALE_RANGE.end());
    if scale_fits(doc, fx, want) {
        return want;
    }
    // The largest scale that fits, by bisection (the fit is monotonic in the scale).
    let (mut lo, mut hi) = (*SCALE_RANGE.start(), want);
    for _ in 0..24 {
        let mid = f32::midpoint(lo, hi);
        if scale_fits(doc, fx, mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo
}

/// A preview scale at most `k` that makes a `w` x `h` preview fit in a texture of `max_side`
/// pixels, or `None` when it already fits.
fn shrunk_k(k: f32, w: u32, h: u32, max_side: u32) -> Option<f32> {
    let big = w.max(h);
    if big <= max_side {
        return None;
    }
    #[allow(clippy::cast_precision_loss)]
    let f = max_side.saturating_sub(2).max(1) as f32 / big as f32;
    Some(k * f)
}

fn colour_row(ui: &mut Ui, id: &str, c: &mut Color, transparent: bool) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 3.0;
        if transparent && swatch(ui, None, &format!("{id}: transparent"), c.a == 0).clicked() {
            *c = Color::TRANSPARENT;
        }
        for s in SWATCHES {
            if swatch(
                ui,
                Some(c32(s)),
                &format!("{id}: {s}"),
                c.a > 0 && same_rgb(*c, s),
            )
            .clicked()
            {
                *c = s;
            }
        }
    });
}

fn slider(ui: &mut Ui, label: &str, v: &mut u32, max: u32) -> bool {
    let name = ui.label(label);
    let r = ui
        .add(
            egui::Slider::new(v, 0..=max)
                .clamping(egui::SliderClamping::Edits)
                .suffix(" px"),
        )
        .labelled_by(name.id);
    ui.end_row();
    r.dragged()
}

#[allow(clippy::too_many_lines)] // one window, top to bottom
fn frame_controls(ui: &mut Ui, st: &mut EditorState) {
    let doc = st.doc();
    let (mut fx, mut scale) = (doc.effects, doc.scale);
    let mut merge = false;
    let (_, _, vw, vh) = doc.visible_pixels();
    let out = doc.scaled_size();

    ui.heading("Image size");
    ui.horizontal(|ui| {
        let mut w = out.width;
        ui.label("Width");
        let r = ui.add(
            egui::DragValue::new(&mut w)
                .range(1..=MAX_OUTPUT_SIDE)
                .clamp_existing_to_range(false)
                .suffix(" px"),
        );
        merge |= r.dragged();
        #[allow(clippy::cast_precision_loss)]
        if r.changed() && w != out.width {
            scale = Some(scale_for_width(st.doc(), &fx, w as f32));
        }
        ui.label(format!("× {} px", out.height));
    });
    ui.horizontal(|ui| {
        for (label, s) in [("50%", 0.5), ("100%", 1.0), ("200%", 2.0)] {
            if ui.button(label).clicked() {
                #[allow(clippy::cast_precision_loss)]
                let w = vw as f32 * s;
                scale = Some(scale_for_width(st.doc(), &fx, w));
            }
        }
    });
    ui.label(
        egui::RichText::new(format!(
            "Visible area {vw} × {vh} px; the export is scaled, the capture is not."
        ))
        .small(),
    );
    if scale.is_some_and(|s| (s - 1.0).abs() < 1e-4) {
        scale = None;
    }

    ui.separator();
    egui::Grid::new("fx-grid")
        .num_columns(2)
        .spacing([12.0, 8.0])
        .show(ui, |ui| {
            let mut on = fx.padding.is_some();
            ui.label("Canvas padding");
            if toggle(ui, "Canvas padding", &mut on) {
                fx.padding = on.then_some(Padding {
                    size: 24,
                    color: Color::WHITE,
                });
            }
            ui.end_row();
            if let Some(p) = &mut fx.padding {
                merge |= slider(ui, "Padding", &mut p.size, MAX_PADDING.min(400));
                ui.label("Colour");
                colour_row(ui, "Padding colour", &mut p.color, true);
                ui.end_row();
            }

            let mut on = fx.border.is_some();
            ui.label("Border");
            if toggle(ui, "Border", &mut on) {
                fx.border = on.then_some(Border {
                    width: 4,
                    color: Color::rgb(0x11, 0x11, 0x11),
                });
            }
            ui.end_row();
            if let Some(b) = &mut fx.border {
                merge |= slider(ui, "Width", &mut b.width, MAX_BORDER.min(60));
                ui.label("Colour");
                colour_row(ui, "Border colour", &mut b.color, false);
                ui.end_row();
            }

            let mut on = fx.torn_edge.is_some();
            ui.label("Torn edge");
            if toggle(ui, "Torn edge", &mut on) {
                fx.torn_edge = on.then(TornEdge::default);
            }
            ui.end_row();
            if let Some(t) = &mut fx.torn_edge {
                ui.label("Sides");
                ui.horizontal(|ui| {
                    ui.checkbox(&mut t.top, "Top");
                    ui.checkbox(&mut t.right, "Right");
                    ui.checkbox(&mut t.bottom, "Bottom");
                    ui.checkbox(&mut t.left, "Left");
                });
                ui.end_row();
                merge |= slider(ui, "Depth", &mut t.depth, MAX_TORN_DEPTH.min(40));
            }

            let mut on = fx.shadow.is_some();
            ui.label("Shadow");
            if toggle(ui, "Shadow", &mut on) {
                fx.shadow = on.then(Shadow::default);
            }
            ui.end_row();
            if let Some(s) = &mut fx.shadow {
                merge |= slider(ui, "Blur", &mut s.blur, MAX_SHADOW_BLUR.min(60));
                for (label, v) in [("Offset x", &mut s.offset_x), ("Offset y", &mut s.offset_y)] {
                    let name = ui.label(label);
                    let lim = MAX_SHADOW_OFFSET.min(40);
                    merge |= ui
                        .add(
                            egui::Slider::new(v, -lim..=lim)
                                .clamping(egui::SliderClamping::Edits)
                                .suffix(" px"),
                        )
                        .labelled_by(name.id)
                        .dragged();
                    ui.end_row();
                }
                let mut a = u32::from(s.color.a);
                let name = ui.label("Strength");
                merge |= ui
                    .add(egui::Slider::new(&mut a, 20..=255).clamping(egui::SliderClamping::Edits))
                    .labelled_by(name.id)
                    .dragged();
                s.color.a = u8::try_from(a).unwrap_or(255);
                ui.end_row();
            }
        });
    let size = {
        let mut d = st.doc().clone();
        d.effects = fx;
        d.scale = scale;
        d.output_size()
    };
    ui.separator();
    ui.label(format!("Export size {} × {} px", size.width, size.height));
    let refused = ui.make_persistent_id("frame-refused");
    if (fx, scale) != (st.doc().effects, st.doc().scale) {
        let ok = st.set_frame(fx, scale, merge);
        ui.data_mut(|d| d.insert_temp(refused, !ok));
    }
    if ui.data(|d| d.get_temp::<bool>(refused)).unwrap_or(false) {
        ui.colored_label(
            ui.visuals().warn_fg_color,
            "That would make the export too large, so it was not applied.",
        );
    }
}

/// Refreshes the effects preview for the canvas when the effects, size or zoom changed.
/// `px_per_doc` is physical pixels per document pixel on screen.
pub fn refresh_preview(
    preview: &mut Option<FramePreview>,
    ctx: &egui::Context,
    st: &EditorState,
    px_per_doc: f32,
    backdrop: Color32,
) {
    let doc = st.doc();
    if doc.effects.is_none() {
        *preview = None;
        return;
    }
    let out = doc.scaled_size();
    let s = doc.scale.unwrap_or(1.0);
    // Preview pixels per output pixel: about screen resolution, never above 1.
    let k = ((px_per_doc / s * 16.0).ceil() / 16.0).clamp(1.0 / 64.0, 1.0);
    let bg = [backdrop.r(), backdrop.g(), backdrop.b()];
    let key = (doc.effects, out.width, out.height, k.to_bits(), bg);
    if preview.as_ref().is_some_and(|p| p.key == key) {
        return;
    }
    let max_side = u32::try_from(ctx.input(|i| i.max_texture_side)).unwrap_or(u32::MAX);
    let render = |k: f32| {
        sc_render::effects::preview(
            out.width,
            out.height,
            &doc.effects,
            k,
            Color::rgb(bg[0], bg[1], bg[2]),
        )
    };
    let (mut k_used, mut rendered) = (k, render(k));
    // A preview wider than the GPU's texture limit would fail validation: render it smaller.
    for _ in 0..3 {
        let Some((pm, _)) = &rendered else { break };
        let Some(smaller) = shrunk_k(k_used, pm.width(), pm.height(), max_side) else {
            break;
        };
        tracing::info!(max_side, "effects preview shrunk to fit the texture limit");
        k_used = smaller;
        rendered = render(k_used);
    }
    let Some((pm, origin)) = rendered.filter(|(pm, _)| pm.width().max(pm.height()) <= max_side)
    else {
        *preview = None;
        return;
    };
    let k = k_used;
    let image =
        ColorImage::from_rgba_premultiplied([pm.width() as usize, pm.height() as usize], pm.data());
    let size = (pm.width(), pm.height());
    match preview {
        Some(p) => {
            p.texture.set(image, TextureOptions::LINEAR);
            p.key = key;
            p.size = size;
            p.origin = origin;
            p.k = k;
        }
        None => {
            *preview = Some(FramePreview {
                key,
                texture: ctx.load_texture("editor-frame", image, TextureOptions::LINEAR),
                size,
                origin,
                k,
            });
        }
    }
}

impl FramePreview {
    /// Draws the preview around `img_rect`, the visible area on screen, which shows `out_w`
    /// output pixels across.
    pub fn paint(&self, painter: &egui::Painter, img_rect: Rect, out_w: u32) {
        #[allow(clippy::cast_precision_loss)]
        let per_px = img_rect.width() / (out_w.max(1) as f32 * self.k);
        #[allow(clippy::cast_precision_loss)]
        let (ox, oy, w, h) = (
            self.origin.0 as f32,
            self.origin.1 as f32,
            self.size.0 as f32,
            self.size.1 as f32,
        );
        let min = img_rect.min - vec2(ox, oy) * per_px;
        painter.image(
            self.texture.id(),
            Rect::from_min_size(min, vec2(w, h) * per_px),
            Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
            Color32::WHITE, // colour-ok: image tint meaning "no tint"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_core::Size;

    fn doc(w: u32, h: u32) -> Document {
        Document::new(Size::new(w, h))
    }

    #[test]
    fn scale_limit_uses_the_whole_canvas_not_the_crop() {
        let mut d = doc(10_000, 1000);
        d.crop = Some(sc_core::Rect::new(0.0, 0.0, 3000.0, 1000.0));
        let s = scale_for_width(&d, &Effects::default(), 6000.0);
        assert!(s < 2.0, "200% would need a 20,000 px canvas: {s}");
        let mut applied = d.clone();
        applied.scale = Some(s);
        assert!(applied.frame_is_valid());
    }

    #[test]
    fn scale_limit_leaves_room_for_the_effect_margins() {
        let d = doc(6000, 4000);
        let fx = Effects {
            padding: Some(Padding {
                size: 400,
                color: Color::WHITE,
            }),
            ..Effects::default()
        };
        let s = scale_for_width(&d, &fx, 1e6);
        let mut applied = d.clone();
        (applied.effects, applied.scale) = (fx, Some(s));
        assert!(applied.frame_is_valid(), "{s}");
        assert!(s > 1.0 && s < *SCALE_RANGE.end());
        // An ordinary request is untouched.
        assert!((scale_for_width(&d, &fx, 3000.0) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn preview_shrinks_only_when_over_the_texture_limit() {
        assert_eq!(shrunk_k(1.0, 8000, 4000, 8192), None);
        let k = shrunk_k(1.0, 8600, 4000, 8192).unwrap();
        assert!(k < 1.0 && 8600.0 * k <= 8192.0);
    }
}
