//! Whole-image effects applied after the annotations: output scale, padding, border, torn
//! edge and drop shadow ([`sc_core::Effects`]). The same pipeline draws the editor's preview
//! frame ([`preview`]) at screen resolution.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::cast_possible_wrap,
    clippy::many_single_char_names
)] // pixel sizes are bounded by `sc_core::effects` limits, far below i32::MAX

use sc_core::{Color, Effects};
use tiny_skia::{
    BlendMode, FillRule, FilterQuality, Mask, Paint, PathBuilder, Pixmap, PixmapPaint, Transform,
};

/// An image with effects applied, and where the (scaled) image's top-left sits in it.
#[derive(Debug)]
pub struct Framed {
    pub pixmap: Pixmap,
    pub origin: (u32, u32),
    /// The torn-edge mask over the framed image (padding and border included), if any.
    torn: Option<Mask>,
    /// Where the framed image (padding and border included) sits in `pixmap`.
    frame_at: (u32, u32),
}

fn px(v: u32, k: f32) -> u32 {
    (v as f32 * k).round() as u32
}

fn color(c: Color) -> tiny_skia::Color {
    tiny_skia::Color::from_rgba8(c.r, c.g, c.b, c.a)
}

/// Applies `fx` to `img`. Effect sizes are output pixels times `k` (1 for export; the preview
/// scale in the editor).
pub fn apply(img: &Pixmap, fx: &Effects, k: f32) -> Option<Framed> {
    let (w, h) = (img.width(), img.height());
    // 1. Padding and border: a larger pixmap, the border colour outside, padding inside.
    let pad = fx.padding.map_or(0, |p| px(p.size, k));
    let bw = fx.border.map_or(0, |b| px(b.width, k));
    let f = pad + bw;
    let (fw, fh) = (w + 2 * f, h + 2 * f);
    let mut framed = Pixmap::new(fw, fh)?;
    if let Some(b) = fx.border {
        framed.fill(color(b.color));
    }
    if let Some(p) = fx.padding
        && let Some(r) = tiny_skia::Rect::from_xywh(
            bw as f32,
            bw as f32,
            (w + 2 * pad) as f32,
            (h + 2 * pad) as f32,
        )
    {
        let mut paint = Paint::default();
        paint.set_color(color(p.color));
        paint.blend_mode = BlendMode::Source;
        framed.fill_rect(r, &paint, Transform::identity(), None);
    }
    framed.draw_pixmap(
        f as i32,
        f as i32,
        img.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        None,
    );
    // 2. Torn edge: cut the chosen sides along a ragged line.
    let torn = fx.torn_edge.filter(|t| t.depth > 0).and_then(|t| {
        let mask = torn_mask(fw, fh, t, k)?;
        framed.apply_mask(&mask);
        Some(mask)
    });
    // 3. Shadow: the framed image's silhouette, tinted, offset and blurred, underneath.
    let Some(s) = fx.shadow else {
        return Some(Framed {
            pixmap: framed,
            origin: (f, f),
            torn,
            frame_at: (0, 0),
        });
    };
    let (out, (left, top)) = drop_shadow(&framed, fx, s, k)?;
    Some(Framed {
        pixmap: out,
        origin: (left + f, top + f),
        torn,
        frame_at: (left, top),
    })
}

/// `framed` over its drop shadow, and where `framed` sits in the result.
fn drop_shadow(
    framed: &Pixmap,
    fx: &Effects,
    s: sc_core::Shadow,
    k: f32,
) -> Option<(Pixmap, (u32, u32))> {
    let (fw, fh) = (framed.width(), framed.height());
    let m = fx.shadow_margins().map(|v| px(v, k));
    let [top, right, bottom, left] = m;
    let mut out = Pixmap::new(fw + left + right, fh + top + bottom)?;
    let (dx, dy) = (
        (s.offset_x as f32 * k).round() as i32,
        (s.offset_y as f32 * k).round() as i32,
    );
    let mut silhouette = Pixmap::new(out.width(), out.height())?;
    let c = tiny_skia::ColorU8::from_rgba(s.color.r, s.color.g, s.color.b, s.color.a);
    let src = framed.data();
    let sw = silhouette.width() as usize;
    for y in 0..fh as usize {
        for x in 0..fw as usize {
            let a = u32::from(src[(y * fw as usize + x) * 4 + 3]);
            if a == 0 {
                continue;
            }
            let tx = x as i64 + i64::from(left) + i64::from(dx);
            let ty = y as i64 + i64::from(top) + i64::from(dy);
            if tx < 0 || ty < 0 || tx >= sw as i64 || ty >= i64::from(out.height()) {
                continue;
            }
            let ca = u32::from(c.alpha()) * a / 255;
            let pm =
                tiny_skia::ColorU8::from_rgba(c.red(), c.green(), c.blue(), ca as u8).premultiply();
            let i = (ty as usize * sw + tx as usize) * 4;
            silhouette.data_mut()[i..i + 4].copy_from_slice(&[
                pm.red(),
                pm.green(),
                pm.blue(),
                pm.alpha(),
            ]);
        }
    }
    let r = (px(s.blur, k) as f32 / 3.0).round() as usize;
    if r > 0 {
        let (ow, oh) = (silhouette.width() as usize, silhouette.height() as usize);
        for _ in 0..3 {
            crate::redact::box_blur_h(silhouette.data_mut(), ow, oh, r);
            crate::redact::box_blur_v(silhouette.data_mut(), ow, oh, r);
        }
    }
    out.draw_pixmap(
        0,
        0,
        silhouette.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        None,
    );
    out.draw_pixmap(
        left as i32,
        top as i32,
        framed.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        None,
    );
    Some((out, (left, top)))
}

/// A small deterministic hash in 0..1, so a torn edge looks the same on every render.
fn noise(i: u32, side: u32) -> f32 {
    let mut x = i.wrapping_mul(0x9E37_79B9) ^ side.wrapping_mul(0x85EB_CA6B);
    x ^= x >> 15;
    x = x.wrapping_mul(0x2C1B_3C6D);
    x ^= x >> 12;
    (x & 0xFFFF) as f32 / 65535.0
}

/// The kept area of a `w`×`h` image whose chosen sides are torn `depth` deep.
fn torn_mask(w: u32, h: u32, t: sc_core::TornEdge, k: f32) -> Option<Mask> {
    let depth = t.depth as f32 * k;
    // Tooth spacing in output pixels, then scaled, so the preview matches the export.
    let step_out = (t.depth as f32 * 0.9).max(4.0);
    let step = step_out * k;
    let (wf, hf) = (w as f32, h as f32);
    // Points along one side, from its start corner to its end corner, as (along, inset).
    let side = |len: f32, id: u32, on: bool| -> Vec<(f32, f32)> {
        if !on {
            return vec![(0.0, 0.0), (len, 0.0)];
        }
        let n = (len / step).ceil().max(1.0) as u32;
        (0..=n)
            .map(|i| {
                let along = (i as f32 * step).min(len);
                let inset = depth * (0.25 + 0.75 * noise(i, id));
                (along, inset)
            })
            .collect()
    };
    let mut pb = PathBuilder::new();
    let mut first = true;
    let mut push = |x: f32, y: f32| {
        if first {
            pb.move_to(x, y);
            first = false;
        } else {
            pb.line_to(x, y);
        }
    };
    for (a, i) in side(wf, 0, t.top) {
        push(a, i);
    }
    for (a, i) in side(hf, 1, t.right) {
        push(wf - i, a);
    }
    for (a, i) in side(wf, 2, t.bottom) {
        push(wf - a, hf - i);
    }
    for (a, i) in side(hf, 3, t.left) {
        push(i, hf - a);
    }
    pb.close();
    let path = pb.finish()?;
    let mut mask = Mask::new(w, h)?;
    mask.fill_path(&path, FillRule::Winding, true, Transform::identity());
    Some(mask)
}

/// The editor's preview of `fx` around an image of `w`×`h` output pixels, drawn at `k`
/// pixels per output pixel over a `backdrop` colour. The image's own area is transparent
/// (except where a torn edge removes it), so the canvas shows the real image through it.
/// Returns the overlay and where the image's top-left sits in it.
pub fn preview(
    w: u32,
    h: u32,
    fx: &Effects,
    k: f32,
    backdrop: Color,
) -> Option<(Pixmap, (u32, u32))> {
    let (iw, ih) = (px(w, k).max(1), px(h, k).max(1));
    let mut solid = Pixmap::new(iw, ih)?;
    solid.fill(tiny_skia::Color::WHITE);
    let framed = apply(&solid, fx, k)?;
    let mut out = Pixmap::new(framed.pixmap.width(), framed.pixmap.height())?;
    out.fill(color(Color { a: 255, ..backdrop }));
    out.draw_pixmap(
        0,
        0,
        framed.pixmap.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        None,
    );
    // Clear the image's area where the image is kept.
    let (ox, oy) = framed.origin;
    let (fx0, fy0) = framed.frame_at;
    let ow = out.width() as usize;
    let data = out.data_mut();
    for y in 0..ih {
        for x in 0..iw {
            let keep = framed.torn.as_ref().map_or(255, |m| {
                let (mx, my) = (x + ox - fx0, y + oy - fy0);
                m.data()[(my * m.width() + mx) as usize]
            });
            let i = ((y + oy) as usize * ow + (x + ox) as usize) * 4;
            let rest = 255 - u32::from(keep);
            for c in &mut data[i..i + 4] {
                *c = (u32::from(*c) * rest / 255) as u8;
            }
        }
    }
    Some((out, (ox, oy)))
}

/// Scales a premultiplied image to `w`×`h` (bilinear, or box-filtered steps when shrinking a
/// lot, so the result is not aliased).
pub fn scale(img: &Pixmap, w: u32, h: u32) -> Option<Pixmap> {
    if (img.width(), img.height()) == (w, h) {
        return Some(img.clone());
    }
    let mut cur = img.clone();
    // Halve first while more than twice too large, so bilinear sampling sees every pixel.
    while cur.width() / 2 >= w.max(1) && cur.height() / 2 >= h.max(1) {
        let mut half = Pixmap::new((cur.width() / 2).max(1), (cur.height() / 2).max(1))?;
        half.draw_pixmap(
            0,
            0,
            cur.as_ref(),
            &PixmapPaint {
                quality: FilterQuality::Bilinear,
                blend_mode: BlendMode::Source,
                ..PixmapPaint::default()
            },
            Transform::from_scale(
                half.width() as f32 / cur.width() as f32,
                half.height() as f32 / cur.height() as f32,
            ),
            None,
        );
        cur = half;
    }
    let mut out = Pixmap::new(w, h)?;
    out.draw_pixmap(
        0,
        0,
        cur.as_ref(),
        &PixmapPaint {
            quality: FilterQuality::Bicubic,
            blend_mode: BlendMode::Source,
            ..PixmapPaint::default()
        },
        Transform::from_scale(
            w as f32 / cur.width() as f32,
            h as f32 / cur.height() as f32,
        ),
        None,
    );
    Some(out)
}
