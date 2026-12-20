//! Parametric objects that read the base image: blur and pixelate (redaction), magnify, and
//! spotlight. They store parameters only and are re-rendered from the base pixels every time.
//!
//! **Redaction guarantee.** A blur or pixelate patch is computed from the base pixels, snapped
//! outwards to whole pixels and drawn fully opaque, whatever the object's opacity, so no
//! original pixel under it survives in a render (`flattened.png`, the thumbnail, exports, the
//! clipboard). Strength is clamped to [`MIN_BLUR`] and [`MIN_BLOCK`] at least. A magnifier
//! samples the base with every visible redaction already applied, so it cannot show what a
//! blur hides. `base.png` in the `.scln` file keeps the original pixels on purpose (that is
//! what keeps the blur editable).

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::cast_possible_wrap,
    clippy::many_single_char_names
)] // pixel sizes come from pixmaps, far below i32::MAX

use std::sync::{Arc, Mutex};

use sc_core::{Object, ObjectId, ObjectKind, Rect};
use tiny_skia::{
    BlendMode, FillRule, FilterQuality, IntSize, Mask, Paint, PathBuilder, Pixmap, PixmapPaint,
    Transform,
};

use crate::PixelRect;

/// Weakest blur radius drawn, in px; weaker settings are raised to it.
pub const MIN_BLUR: f32 = 4.0;
/// Smallest pixelate block drawn, in px.
pub const MIN_BLOCK: f32 = 4.0;
/// Largest magnification drawn.
pub const MAX_ZOOM: f32 = 32.0;
/// Patches kept by a [`Patches`] cache, and the most bytes they may hold together.
const CACHE_ENTRIES: usize = 16;
const CACHE_BYTES: usize = 256 << 20;

/// The parameters of one redaction, in whole base pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BlurSpec {
    pub area: PixelRect,
    /// Radius or block size after clamping, as `f32` bits.
    strength: u32,
    pub pixelate: bool,
}

impl BlurSpec {
    /// The redaction a blur object asks for on a `w`×`h` base; `None` if it covers nothing or
    /// is not a blur.
    pub fn of(o: &Object, w: u32, h: u32) -> Option<Self> {
        let ObjectKind::Blur {
            rect,
            radius,
            pixelate,
        } = &o.kind
        else {
            return None;
        };
        let min = if *pixelate { MIN_BLOCK } else { MIN_BLUR };
        let strength = if radius.is_finite() {
            radius.clamp(min, sc_core::object::MAX_BLUR)
        } else {
            min
        };
        Some(Self {
            area: PixelRect::covering(*rect, w, h)?,
            strength: strength.to_bits(),
            pixelate: *pixelate,
        })
    }

    fn strength(self) -> f32 {
        f32::from_bits(self.strength)
    }
}

/// One cached redaction: its parameters and pixels.
type Patch = (BlurSpec, Arc<Pixmap>);

/// A small cache of computed redaction patches, so dragging other objects (or the canvas
/// re-rendering) does not blur the same area again. One cache belongs to one base image.
#[derive(Debug, Default, Clone)]
pub struct Patches {
    inner: Arc<Mutex<Vec<Patch>>>,
}

impl Patches {
    /// The patch for `spec`, computed from `base` if it is not cached.
    pub fn get(&self, base: &Pixmap, spec: BlurSpec) -> Option<Arc<Pixmap>> {
        if let Ok(cache) = self.inner.lock()
            && let Some((_, p)) = cache.iter().find(|(k, _)| *k == spec)
        {
            return Some(Arc::clone(p));
        }
        let patch = Arc::new(compute(base, spec)?);
        if let Ok(mut cache) = self.inner.lock() {
            cache.retain(|(k, _)| *k != spec);
            cache.push((spec, Arc::clone(&patch)));
            let mut bytes: usize = cache.iter().map(|(_, p)| p.data().len()).sum();
            while cache.len() > CACHE_ENTRIES || (bytes > CACHE_BYTES && cache.len() > 1) {
                bytes -= cache.remove(0).1.data().len();
            }
        }
        Some(patch)
    }
}

/// Everything parametric objects need besides the object itself.
#[derive(Debug)]
pub struct Sources<'a> {
    /// The whole base image, premultiplied; `None` draws placeholders.
    pub base: Option<&'a Pixmap>,
    pub patches: &'a Patches,
    /// Every visible redaction in the document, whatever is being drawn, for magnifiers.
    pub blurs: Vec<BlurSpec>,
    /// The spotlights drawn together, at the first one's place in z-order.
    pub spot: Option<Spot>,
}

/// All spotlights in a render: dims everything outside any of `rects`.
#[derive(Debug, Clone)]
pub struct Spot {
    pub first: ObjectId,
    pub rects: Vec<Rect>,
    /// 0 to 1: how dark the outside gets.
    pub dim: f32,
}

impl<'a> Sources<'a> {
    /// Collects the redactions and spotlights of `objects` (those `include` accepts, for the
    /// spotlight) for a render over `base`.
    pub fn new(
        objects: &[Object],
        base: Option<&'a Pixmap>,
        patches: &'a Patches,
        include: &dyn Fn(&Object) -> bool,
    ) -> Self {
        let (w, h) = base.map_or((0, 0), |b| (b.width(), b.height()));
        let blurs = objects
            .iter()
            .filter(|o| !o.hidden)
            .filter_map(|o| BlurSpec::of(o, w, h))
            .collect();
        let spots: Vec<&Object> = objects
            .iter()
            .filter(|o| !o.hidden && include(o))
            .filter(|o| matches!(o.kind, ObjectKind::Spotlight { .. }))
            .collect();
        let spot = spots.first().map(|first| Spot {
            first: first.id,
            rects: spots.iter().map(|o| o.bounds()).collect(),
            dim: spots
                .iter()
                .map(|o| match o.kind {
                    ObjectKind::Spotlight { dim, .. } => dim,
                    _ => 0.0,
                })
                .fold(0.0, f32::max)
                .clamp(0.0, 1.0),
        });
        Self {
            base,
            patches,
            blurs,
            spot,
        }
    }
}

/// Draws a blur or pixelate patch: opaque, whole pixels.
pub fn blur(pm: &mut Pixmap, o: &Object, ts: Transform, src: &Sources) -> bool {
    let Some(base) = src.base else { return false };
    let Some(spec) = BlurSpec::of(o, base.width(), base.height()) else {
        return true;
    };
    let Some(patch) = src.patches.get(base, spec) else {
        return true;
    };
    draw_patch(pm, &patch, spec.area, ts);
    true
}

#[allow(clippy::cast_precision_loss, clippy::cast_possible_wrap)]
fn draw_patch(pm: &mut Pixmap, patch: &Pixmap, at: PixelRect, ts: Transform) {
    let ts = ts.pre_translate(at.x as f32, at.y as f32);
    let scaled = (ts.sx - 1.0).abs() > 1e-6 || (ts.sy - 1.0).abs() > 1e-6;
    let integral = ts.tx.fract() == 0.0 && ts.ty.fract() == 0.0;
    if !scaled && integral && ts.kx == 0.0 && ts.ky == 0.0 {
        // Export: copy pixels exactly, replacing what is under them.
        #[allow(clippy::cast_possible_truncation)]
        pm.draw_pixmap(
            ts.tx as i32,
            ts.ty as i32,
            patch.as_ref(),
            &PixmapPaint {
                blend_mode: BlendMode::Source,
                ..PixmapPaint::default()
            },
            Transform::identity(),
            None,
        );
        return;
    }
    pm.draw_pixmap(
        0,
        0,
        patch.as_ref(),
        &PixmapPaint {
            quality: if ts.sx < 1.0 {
                FilterQuality::Bilinear
            } else {
                FilterQuality::Nearest
            },
            ..PixmapPaint::default()
        },
        ts,
        None,
    );
}

/// The base pixels of `area` with every redaction in `blurs` applied.
fn redacted(base: &Pixmap, area: PixelRect, blurs: &[BlurSpec], patches: &Patches) -> Pixmap {
    let mut out = Pixmap::new(area.width, area.height).unwrap_or_else(|| {
        Pixmap::new(1, 1).expect("1×1 pixmap") // unreachable: area is non-empty
    });
    #[allow(clippy::cast_possible_wrap)]
    let (ax, ay) = (area.x as i32, area.y as i32);
    out.draw_pixmap(
        -ax,
        -ay,
        base.as_ref(),
        &PixmapPaint {
            blend_mode: BlendMode::Source,
            ..PixmapPaint::default()
        },
        Transform::identity(),
        None,
    );
    for b in blurs {
        if intersects(b.area, area)
            && let Some(p) = patches.get(base, *b)
        {
            #[allow(clippy::cast_possible_wrap)]
            out.draw_pixmap(
                b.area.x as i32 - ax,
                b.area.y as i32 - ay,
                Pixmap::as_ref(&p),
                &PixmapPaint {
                    blend_mode: BlendMode::Source,
                    ..PixmapPaint::default()
                },
                Transform::identity(),
                None,
            );
        }
    }
    out
}

fn intersects(a: PixelRect, b: PixelRect) -> bool {
    a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height
}

/// Draws a magnifier: the (redacted) base under `source`, scaled into the lens `rect`, clipped
/// to a circle or rounded square, with a rim in the stroke colour.
pub fn magnify(pm: &mut Pixmap, o: &Object, ts: Transform, src: &Sources) -> bool {
    let ObjectKind::Magnify {
        source,
        rect,
        circle,
    } = &o.kind
    else {
        return false;
    };
    let Some(base) = src.base else { return false };
    let Some(area) = PixelRect::covering(*source, base.width(), base.height()) else {
        return true;
    };
    if rect.width < 1.0 || rect.height < 1.0 {
        return true;
    }
    let patch = redacted(base, area, &src.blurs, src.patches);
    let Some(lens) = lens_path(*rect, *circle) else {
        return true;
    };
    let s = &o.style;
    if s.shadow {
        let mut p = Paint::default();
        p.set_color_rgba8(0, 0, 0, 90);
        pm.fill_path(
            &lens,
            &p,
            FillRule::Winding,
            ts.pre_translate(3.0, 3.0),
            None,
        );
    }
    #[allow(clippy::cast_precision_loss)]
    let (zx, zy) = (
        (rect.width / area.width as f32).min(MAX_ZOOM),
        (rect.height / area.height as f32).min(MAX_ZOOM),
    );
    let Some(mut mask) = Mask::new(pm.width(), pm.height()) else {
        return true;
    };
    mask.fill_path(&lens, FillRule::Winding, true, ts);
    // Centre the (possibly zoom-capped) source in the lens.
    #[allow(clippy::cast_precision_loss)]
    let (dw, dh) = (area.width as f32 * zx, area.height as f32 * zy);
    let lens_ts = ts
        .pre_translate(
            rect.x + (rect.width - dw) / 2.0,
            rect.y + (rect.height - dh) / 2.0,
        )
        .pre_scale(zx, zy);
    pm.draw_pixmap(
        0,
        0,
        patch.as_ref(),
        &PixmapPaint {
            quality: FilterQuality::Nearest,
            ..PixmapPaint::default()
        },
        lens_ts,
        Some(&mask),
    );
    if s.stroke_width > 0.0 {
        let mut p = Paint::default();
        p.set_color_rgba8(s.stroke.r, s.stroke.g, s.stroke.b, s.stroke.a);
        p.anti_alias = true;
        let stroke = tiny_skia::Stroke {
            width: s.stroke_width,
            ..tiny_skia::Stroke::default()
        };
        pm.stroke_path(&lens, &p, &stroke, ts, None);
    }
    true
}

fn lens_path(r: Rect, circle: bool) -> Option<tiny_skia::Path> {
    let rect = tiny_skia::Rect::from_xywh(r.x, r.y, r.width, r.height)?;
    if circle {
        PathBuilder::from_oval(rect)
    } else {
        crate::draw::rounded_rect(r, 6.0_f32.min(r.width / 2.0).min(r.height / 2.0))
    }
}

/// Draws every spotlight at once, at the first one's place: dims the whole pixmap except
/// the spotlight rectangles. Later spotlights draw nothing.
pub fn spotlight(pm: &mut Pixmap, o: &Object, ts: Transform, src: &Sources) {
    let Some(spot) = src.spot.as_ref().filter(|s| s.first == o.id) else {
        return;
    };
    let Some(mut layer) = Pixmap::new(pm.width(), pm.height()) else {
        return;
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let alpha = (spot.dim * 255.0).round().clamp(0.0, 255.0) as u8;
    layer.fill(tiny_skia::Color::from_rgba8(0, 0, 0, alpha));
    let mut clear = Paint {
        blend_mode: BlendMode::Clear,
        ..Paint::default()
    };
    clear.anti_alias = true;
    for r in &spot.rects {
        if let Some(rect) =
            tiny_skia::Rect::from_xywh(r.x, r.y, r.width.max(0.01), r.height.max(0.01))
        {
            layer.fill_rect(rect, &clear, ts, None);
        }
    }
    pm.draw_pixmap(
        0,
        0,
        layer.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        None,
    );
}

/// Blurs or pixelates `spec.area` of `base`.
fn compute(base: &Pixmap, spec: BlurSpec) -> Option<Pixmap> {
    let a = spec.area;
    if spec.pixelate {
        return Some(pixelate(base, a, spec.strength()));
    }
    // Sample a margin around the area so its edges blur into their surroundings.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let box_r = ((spec.strength() / 2.0).round() as u32).max(1);
    let margin = box_r * 3;
    let x0 = a.x.saturating_sub(margin);
    let y0 = a.y.saturating_sub(margin);
    let x1 = (a.x + a.width + margin).min(base.width());
    let y1 = (a.y + a.height + margin).min(base.height());
    let (w, h) = (x1 - x0, y1 - y0);
    let mut buf = crop(base, x0, y0, w, h);
    for _ in 0..3 {
        box_blur_h(&mut buf, w as usize, h as usize, box_r as usize);
        box_blur_v(&mut buf, w as usize, h as usize, box_r as usize);
    }
    let (ox, oy) = ((a.x - x0) as usize, (a.y - y0) as usize);
    let mut out = Vec::with_capacity(a.width as usize * a.height as usize * 4);
    for row in 0..a.height as usize {
        let start = ((oy + row) * w as usize + ox) * 4;
        out.extend_from_slice(&buf[start..start + a.width as usize * 4]);
    }
    Pixmap::from_vec(out, IntSize::from_wh(a.width, a.height)?)
}

fn crop(base: &Pixmap, x: u32, y: u32, w: u32, h: u32) -> Vec<u8> {
    let stride = base.width() as usize * 4;
    let mut out = Vec::with_capacity(w as usize * h as usize * 4);
    for row in y as usize..(y + h) as usize {
        let s = row * stride + x as usize * 4;
        out.extend_from_slice(&base.data()[s..s + w as usize * 4]);
    }
    out
}

/// One horizontal box-blur pass of radius `r` (edge pixels repeat), in place.
pub(crate) fn box_blur_h(buf: &mut [u8], w: usize, h: usize, r: usize) {
    let mut line = vec![0u8; w * 4];
    let div = (2 * r + 1) as u32;
    for y in 0..h {
        let row = &mut buf[y * w * 4..(y + 1) * w * 4];
        line.copy_from_slice(row);
        let px =
            |i: isize, c: usize| u32::from(line[(i.clamp(0, w as isize - 1) as usize) * 4 + c]);
        for c in 0..4 {
            let mut sum: u32 = (-(r as isize)..=r as isize).map(|i| px(i, c)).sum();
            for x in 0..w {
                row[x * 4 + c] = u8::try_from((sum + div / 2) / div).unwrap_or(255);
                let xi = x as isize;
                sum = sum + px(xi + r as isize + 1, c) - px(xi - r as isize, c);
            }
        }
    }
}

/// One vertical box-blur pass of radius `r`, in place.
pub(crate) fn box_blur_v(buf: &mut [u8], w: usize, h: usize, r: usize) {
    let mut col = vec![0u8; h * 4];
    let div = (2 * r + 1) as u32;
    for x in 0..w {
        for y in 0..h {
            col[y * 4..y * 4 + 4].copy_from_slice(&buf[(y * w + x) * 4..(y * w + x) * 4 + 4]);
        }
        let px = |i: isize, c: usize| u32::from(col[(i.clamp(0, h as isize - 1) as usize) * 4 + c]);
        for c in 0..4 {
            let mut sum: u32 = (-(r as isize)..=r as isize).map(|i| px(i, c)).sum();
            for y in 0..h {
                buf[(y * w + x) * 4 + c] = u8::try_from((sum + div / 2) / div).unwrap_or(255);
                let yi = y as isize;
                sum = sum + px(yi + r as isize + 1, c) - px(yi - r as isize, c);
            }
        }
    }
}

/// Replaces each `block`-sized square of `area` (aligned to its top-left) by an average.
/// Every block averages a full `block`×`block` window of the base (moved inwards at the image
/// edges), so a partial block at the area's edge never shows a single original pixel.
fn pixelate(base: &Pixmap, a: PixelRect, block: f32) -> Pixmap {
    let b = (block.round() as u32).max(1);
    let (img_w, img_h) = (base.width(), base.height());
    let stride = img_w as usize * 4;
    let data = base.data();
    // The sampling window for a block starting at `start` with `len` pixels on an axis.
    let window = |start: u32, len: u32, limit: u32| {
        let want = b.max(len).min(limit);
        let s = start.min(limit - want);
        (s, want)
    };
    let mut out = vec![0u8; a.width as usize * a.height as usize * 4];
    let w = a.width as usize;
    let mut by = 0;
    while by < a.height {
        let bh = b.min(a.height - by);
        let (sy, sh) = window(a.y + by, bh, img_h);
        let mut bx = 0;
        while bx < a.width {
            let bw = b.min(a.width - bx);
            let (sx, sw) = window(a.x + bx, bw, img_w);
            let mut sum = [0u64; 4];
            for y in sy..sy + sh {
                let row = y as usize * stride;
                for x in sx..sx + sw {
                    let i = row + x as usize * 4;
                    for (c, v) in sum.iter_mut().enumerate() {
                        *v += u64::from(data[i + c]);
                    }
                }
            }
            let n = u64::from(sw) * u64::from(sh);
            let avg = sum.map(|v| u8::try_from((v + n / 2) / n).unwrap_or(255));
            for y in by..by + bh {
                for x in bx..bx + bw {
                    let i = (y as usize * w + x as usize) * 4;
                    out[i..i + 4].copy_from_slice(&avg);
                }
            }
            bx += bw;
        }
        by += bh;
    }
    Pixmap::from_vec(
        out,
        IntSize::from_wh(a.width, a.height).expect("non-empty area"),
    )
    .expect("buffer matches the area")
}

#[cfg(test)]
#[path = "redact_tests.rs"]
mod tests;
