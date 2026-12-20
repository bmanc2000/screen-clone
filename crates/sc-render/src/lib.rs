//! Rasterises a Screen Clone [`Document`] onto its capture with tiny-skia, and encodes the
//! result as PNG, JPEG, WebP or BMP.
//!
//! Every object kind is drawn except bitmaps (the captured cursor), which show a dashed
//! placeholder box. Blur, magnify and spotlight are re-rendered from the base pixels; see
//! [`redact`] for the redaction guarantee. [`flatten`] then applies the document's output
//! scale and effects.

mod draw;
pub mod effects;
pub mod redact;
mod text;

use std::io::Cursor;

use image::{ImageEncoder as _, RgbaImage};
use sc_core::{Document, Rect, Style};
use tiny_skia::{IntSize, Transform};

pub use draw::{CALLOUT_PADDING, TEXT_PADDING, callout_path, head_length};
pub use redact::Patches;
pub use text::{BUNDLED_FAMILY, FontBook};
pub use tiny_skia::Pixmap;

/// Why rendering or encoding failed.
#[derive(Debug, thiserror::Error)]
pub enum RenderError {
    #[error("the base image is {found:?} but the document's canvas is {expected:?}")]
    SizeMismatch {
        found: (u32, u32),
        expected: (u32, u32),
    },
    #[error("the image is empty or too large to render ({0}×{1})")]
    BadSize(u32, u32),
    #[error("encoding failed: {0}")]
    Encode(#[from] image::ImageError),
}

/// An integer pixel rectangle inside the canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PixelRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl PixelRect {
    /// The smallest pixel rectangle covering `r`, clipped to a `width`×`height` canvas.
    /// `None` when nothing is left.
    pub fn covering(r: Rect, width: u32, height: u32) -> Option<Self> {
        #[allow(clippy::cast_precision_loss)]
        let (cw, ch) = (width as f32, height as f32);
        let x0 = r.x.floor().clamp(0.0, cw);
        let y0 = r.y.floor().clamp(0.0, ch);
        let x1 = r.right().ceil().clamp(0.0, cw);
        let y1 = r.bottom().ceil().clamp(0.0, ch);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped above
        let px = Self {
            x: x0 as u32,
            y: y0 as u32,
            width: (x1 - x0) as u32,
            height: (y1 - y0) as u32,
        };
        (px.width > 0 && px.height > 0).then_some(px)
    }
}

/// A premultiplied copy of a straight-alpha image, the form [`render_region`] draws from.
/// `None` for an empty image.
pub fn premultiplied(img: &RgbaImage) -> Option<Pixmap> {
    let mut data = Vec::with_capacity(img.as_raw().len());
    for &[r, g, b, a] in img.as_raw().as_chunks::<4>().0 {
        let c = tiny_skia::ColorU8::from_rgba(r, g, b, a).premultiply();
        data.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
    }
    Pixmap::from_vec(data, IntSize::from_wh(img.width(), img.height())?)
}

/// Renders the document area `area` at `scale` output pixels per document pixel: the base
/// image, then, in z-order, every visible object that `include` accepts and that reaches into
/// the area. The editor lays these opaque tiles over its base texture, so blend modes such as
/// a highlight's multiply composite against the real pixels. `patches` caches redactions
/// computed from `base` (one cache per base image).
pub fn render_region(
    doc: &Document,
    base: &Pixmap,
    area: PixelRect,
    scale: f32,
    fonts: &FontBook,
    patches: &Patches,
    include: &dyn Fn(&sc_core::Object) -> bool,
) -> Option<Pixmap> {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    let (w, h) = (
        ((area.width as f32 * scale).ceil() as u32).max(1),
        ((area.height as f32 * scale).ceil() as u32).max(1),
    );
    let mut pm = Pixmap::new(w, h)?;
    #[allow(clippy::cast_precision_loss)]
    let ts = Transform::from_scale(scale, scale).pre_translate(-(area.x as f32), -(area.y as f32));
    let quality = if scale < 1.0 {
        tiny_skia::FilterQuality::Bilinear
    } else {
        tiny_skia::FilterQuality::Nearest
    };
    pm.draw_pixmap(
        0,
        0,
        base.as_ref(),
        &tiny_skia::PixmapPaint {
            quality,
            ..tiny_skia::PixmapPaint::default()
        },
        ts,
        None,
    );
    #[allow(clippy::cast_precision_loss)]
    let region = Rect::new(
        area.x as f32,
        area.y as f32,
        area.width as f32,
        area.height as f32,
    );
    let src = redact::Sources::new(&doc.objects, Some(base), patches, include);
    let mut scratch = None;
    for o in &doc.objects {
        if include(o) && paint_bounds(o).intersect(&region).is_some() {
            draw::object(&mut pm, &mut scratch, o, ts, fonts, &src);
        }
    }
    Some(pm)
}

/// Bounds that cover everything an object paints: its geometry plus stroke, outline, heads
/// and shadow. The editor uses it to size the annotation layer. A spotlight paints the whole
/// image (it dims the outside), so its bounds are unlimited.
pub fn paint_bounds(o: &sc_core::Object) -> Rect {
    if matches!(o.kind, sc_core::ObjectKind::Spotlight { .. }) {
        return Rect::new(-1.0e9, -1.0e9, 2.0e9, 2.0e9);
    }
    let b = o.bounds();
    let s = &o.style;
    let m = s.stroke_width.max(0.0) / 2.0 + head_length(s.stroke_width) + 8.0;
    Rect::new(b.x - m, b.y - m, b.width + 2.0 * m, b.height + 2.0 * m)
}

/// The size a text object needs to show `text` wrapped at `max_width` px.
pub fn measure_text(fonts: &FontBook, style: &Style, text: &str, max_width: f32) -> (f32, f32) {
    draw::measure_text(fonts, style, text, max_width)
}

/// Flattens `doc` onto `base`: the visible (cropped) area with every visible annotation drawn,
/// scaled to the document's output scale, with its effects applied, as straight (not
/// premultiplied) RGBA. Its size is [`Document::output_size`].
///
/// # Errors
/// When `base` does not match the canvas size, the visible area is empty, or the output is
/// too large to allocate.
pub fn flatten(
    doc: &Document,
    base: &RgbaImage,
    fonts: &FontBook,
) -> Result<RgbaImage, RenderError> {
    let expected = (doc.canvas.width, doc.canvas.height);
    if base.dimensions() != expected {
        return Err(RenderError::SizeMismatch {
            found: base.dimensions(),
            expected,
        });
    }
    let area = PixelRect::covering(doc.visible_rect(), base.width(), base.height())
        .ok_or(RenderError::BadSize(base.width(), base.height()))?;
    let full = premultiplied(base).ok_or(RenderError::BadSize(base.width(), base.height()))?;
    let mut pm = Pixmap::new(area.width, area.height)
        .ok_or(RenderError::BadSize(area.width, area.height))?;
    #[allow(clippy::cast_possible_wrap)] // canvas sizes are far below i32::MAX
    pm.draw_pixmap(
        -(area.x as i32),
        -(area.y as i32),
        full.as_ref(),
        &tiny_skia::PixmapPaint {
            blend_mode: tiny_skia::BlendMode::Source,
            ..tiny_skia::PixmapPaint::default()
        },
        Transform::identity(),
        None,
    );
    #[allow(clippy::cast_precision_loss)]
    let ts = Transform::from_translate(-(area.x as f32), -(area.y as f32));
    let patches = Patches::default();
    let src = redact::Sources::new(&doc.objects, Some(&full), &patches, &|_| true);
    let mut scratch: Option<Pixmap> = None;
    for o in &doc.objects {
        draw::object(&mut pm, &mut scratch, o, ts, fonts, &src);
    }
    let size = doc.scaled_size();
    let bad = || RenderError::BadSize(size.width, size.height);
    if (size.width, size.height) != (pm.width(), pm.height()) {
        pm = effects::scale(&pm, size.width, size.height).ok_or_else(bad)?;
    }
    if !doc.effects.is_none() {
        pm = effects::apply(&pm, &doc.effects, 1.0)
            .ok_or_else(bad)?
            .pixmap;
    }
    Ok(to_straight(&pm))
}

/// Converts a premultiplied pixmap to a straight-alpha image.
///
/// # Panics
/// Never: the output buffer is sized from the pixmap.
pub fn to_straight(pm: &Pixmap) -> RgbaImage {
    let mut out = Vec::with_capacity(pm.data().len());
    for p in pm.pixels() {
        let c = p.demultiply();
        out.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
    }
    RgbaImage::from_raw(pm.width(), pm.height(), out).expect("buffer matches the pixmap size")
}

/// Image formats for export.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Png,
    /// Quality 1–100. Transparent pixels are composited onto white.
    Jpeg(u8),
    /// Lossless WebP.
    WebP,
    /// Transparent pixels are composited onto white.
    Bmp,
}

impl ExportFormat {
    /// Every format, in the order the Save as dialog lists them.
    pub const ALL: [ExportFormat; 4] = [Self::Png, Self::Jpeg(90), Self::WebP, Self::Bmp];

    /// The format for a file extension (case-insensitive), JPEG at quality 90.
    pub fn from_extension(ext: &str) -> Option<Self> {
        match ext.to_ascii_lowercase().as_str() {
            "png" => Some(Self::Png),
            "jpg" | "jpeg" => Some(Self::Jpeg(90)),
            "webp" => Some(Self::WebP),
            "bmp" => Some(Self::Bmp),
            _ => None,
        }
    }

    /// The usual extension, without a dot.
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg(_) => "jpg",
            Self::WebP => "webp",
            Self::Bmp => "bmp",
        }
    }

    /// A short name for dialogs.
    pub fn label(self) -> &'static str {
        match self {
            Self::Png => "PNG",
            Self::Jpeg(_) => "JPEG",
            Self::WebP => "WebP",
            Self::Bmp => "BMP",
        }
    }
}

/// `img` over white, as RGB, for formats without alpha.
fn over_white(img: &RgbaImage) -> image::RgbImage {
    let mut out = image::RgbImage::new(img.width(), img.height());
    for (src, dst) in img.pixels().zip(out.pixels_mut()) {
        let a = u16::from(src.0[3]);
        for i in 0..3 {
            let v = (u16::from(src.0[i]) * a + 255 * (255 - a) + 127) / 255;
            dst.0[i] = u8::try_from(v).unwrap_or(u8::MAX);
        }
    }
    out
}

/// Encodes `img` in `format`.
///
/// # Errors
/// When the encoder fails (for example a zero-sized image).
pub fn encode(img: &RgbaImage, format: ExportFormat) -> Result<Vec<u8>, RenderError> {
    let mut out = Cursor::new(Vec::new());
    let (w, h) = img.dimensions();
    match format {
        ExportFormat::Png => image::codecs::png::PngEncoder::new(&mut out).write_image(
            img.as_raw(),
            w,
            h,
            image::ExtendedColorType::Rgba8,
        )?,
        ExportFormat::WebP => image::codecs::webp::WebPEncoder::new_lossless(&mut out)
            .write_image(img.as_raw(), w, h, image::ExtendedColorType::Rgba8)?,
        ExportFormat::Jpeg(q) => {
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, q.clamp(1, 100))
                .write_image(
                    over_white(img).as_raw(),
                    w,
                    h,
                    image::ExtendedColorType::Rgb8,
                )?;
        }
        ExportFormat::Bmp => image::codecs::bmp::BmpEncoder::new(&mut out).write_image(
            over_white(img).as_raw(),
            w,
            h,
            image::ExtendedColorType::Rgb8,
        )?,
    }
    Ok(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_core::{Object, ObjectKind, Size};

    fn base(w: u32, h: u32) -> RgbaImage {
        RgbaImage::from_fn(w, h, |x, y| {
            image::Rgba([
                u8::try_from(x % 256).unwrap(),
                u8::try_from(y % 256).unwrap(),
                50,
                255,
            ])
        })
    }

    #[test]
    fn flatten_without_objects_returns_the_base() {
        let img = base(20, 10);
        let doc = Document::new(Size::new(20, 10));
        assert_eq!(flatten(&doc, &img, &FontBook::bundled()).unwrap(), img);
    }

    #[test]
    fn flatten_applies_the_crop() {
        let img = base(20, 10);
        let mut doc = Document::new(Size::new(20, 10));
        doc.crop = Some(Rect::new(5.0, 2.0, 10.0, 4.0));
        let out = flatten(&doc, &img, &FontBook::bundled()).unwrap();
        assert_eq!(out.dimensions(), (10, 4));
        assert_eq!(out.get_pixel(0, 0), img.get_pixel(5, 2));
    }

    #[test]
    fn flatten_rejects_a_mismatched_base() {
        let doc = Document::new(Size::new(20, 10));
        assert!(matches!(
            flatten(&doc, &base(5, 5), &FontBook::bundled()),
            Err(RenderError::SizeMismatch { .. })
        ));
    }

    #[test]
    fn regions_draw_over_the_base_and_respect_include_and_hidden() {
        let img = base(20, 20);
        let mut doc = Document::new(Size::new(20, 20));
        let mut o = Object::new(ObjectKind::Highlight {
            rect: Rect::new(0.0, 0.0, 20.0, 20.0),
        });
        o.style.stroke = sc_core::Color::HIGHLIGHT_YELLOW;
        doc.objects.push(o.clone());
        let area = PixelRect::covering(doc.visible_rect(), 20, 20).unwrap();
        let fonts = FontBook::bundled();
        let pm = premultiplied(&img).unwrap();
        let p = Patches::default();
        let excluded = render_region(&doc, &pm, area, 1.0, &fonts, &p, &|x| x.id != o.id).unwrap();
        assert_eq!(to_straight(&excluded), img, "only the base");
        // A highlight blends with the real pixels (this base is dark, so it lightens them).
        let drawn =
            to_straight(&render_region(&doc, &pm, area, 1.0, &fonts, &p, &|_| true).unwrap());
        let (b, d) = (img.get_pixel(15, 3).0, drawn.get_pixel(15, 3).0);
        assert!(d[0] >= b[0] && d[1] > b[1] && d[3] == 255, "{b:?} -> {d:?}");
        assert_eq!(
            drawn,
            flatten(&doc, &img, &fonts).unwrap(),
            "matches the export"
        );
        doc.objects[0].hidden = true;
        let hidden = render_region(&doc, &pm, area, 1.0, &fonts, &p, &|_| true).unwrap();
        assert_eq!(to_straight(&hidden), img);
        // Half scale gives half the pixels.
        let half = render_region(&doc, &pm, area, 0.5, &fonts, &p, &|_| true).unwrap();
        assert_eq!((half.width(), half.height()), (10, 10));
    }

    #[test]
    fn export_stays_pixel_aligned_after_a_crop() {
        let img = base(40, 30);
        let mut doc = Document::new(Size::new(40, 30));
        doc.crop = Some(Rect::new(10.0, 5.0, 20.0, 20.0));
        let mut o = Object::new(ObjectKind::Shape {
            rect: Rect::new(12.0, 7.0, 4.0, 3.0),
            shape: sc_core::ShapeKind::Rectangle,
        });
        o.style.stroke_width = 0.0;
        o.style.outline = None;
        o.style.fill = sc_core::Color::BLACK;
        doc.objects.push(o);
        let out = flatten(&doc, &img, &FontBook::bundled()).unwrap();
        assert_eq!(out.dimensions(), (20, 20));
        for (x, y) in [(2, 2), (5, 4)] {
            assert_eq!(out.get_pixel(x, y).0, [0, 0, 0, 255], "inside at {x},{y}");
        }
        for (x, y) in [(1, 2), (6, 2), (2, 1), (2, 5)] {
            assert_eq!(
                out.get_pixel(x, y),
                img.get_pixel(x + 10, y + 5),
                "outside at {x},{y}"
            );
        }
    }

    #[test]
    fn covering_rounds_outwards_and_clips() {
        assert_eq!(
            PixelRect::covering(Rect::new(-3.5, 1.2, 10.0, 2.0), 5, 5),
            Some(PixelRect {
                x: 0,
                y: 1,
                width: 5,
                height: 3
            })
        );
        assert_eq!(
            PixelRect::covering(Rect::new(10.0, 10.0, 2.0, 2.0), 5, 5),
            None
        );
    }

    #[test]
    fn every_format_encodes_and_decodes() {
        let mut img = base(8, 6);
        img.put_pixel(0, 0, image::Rgba([0, 0, 0, 0]));
        for f in ExportFormat::ALL {
            let bytes = encode(&img, f).unwrap();
            let back = image::load_from_memory(&bytes).unwrap().to_rgba8();
            assert_eq!(back.dimensions(), (8, 6), "{f:?}");
            if matches!(f, ExportFormat::Png | ExportFormat::WebP) {
                assert_eq!(back, img, "{f:?} is lossless");
            } else {
                // No alpha: the transparent pixel became white.
                assert!(back.get_pixel(0, 0).0[0] > 240, "{f:?}");
            }
            assert_eq!(ExportFormat::from_extension(f.extension()), Some(f));
        }
        assert_eq!(
            ExportFormat::from_extension("JPEG"),
            Some(ExportFormat::Jpeg(90))
        );
        assert_eq!(ExportFormat::from_extension("gif"), None);
    }

    #[test]
    fn measured_text_grows_with_content() {
        let fonts = FontBook::bundled();
        let s = Style::default();
        let (w1, h1) = measure_text(&fonts, &s, "Hi", 500.0);
        let (w2, _) = measure_text(&fonts, &s, "Hello there", 500.0);
        let (_, h3) = measure_text(&fonts, &s, "Hello there", 30.0);
        assert!(w2 > w1 && h3 > h1);
    }
}
