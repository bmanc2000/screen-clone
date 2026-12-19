//! Rasterises a Screen Clone [`Document`] onto its capture with tiny-skia, and encodes the
//! result as PNG, JPEG, WebP or BMP.
//!
//! Arrows, lines, shapes, text, highlights and pen strokes are drawn; other object kinds show a
//! dashed placeholder box until milestone M4 implements them.

mod draw;
mod text;

use std::io::Cursor;

use image::{ImageEncoder as _, RgbaImage};
use sc_core::{Document, ObjectId, Rect, Style};
use tiny_skia::{IntSize, Pixmap, Transform};

pub use draw::{TEXT_PADDING, head_length};
pub use text::{BUNDLED_FAMILY, FontBook};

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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

/// A premultiplied RGBA pixmap of `area` with only the annotations drawn (transparent
/// elsewhere), for the editor to lay over the base image. Objects whose id is `skip` are left
/// out (the editor draws text being edited itself).
pub fn render_annotations(
    doc: &Document,
    area: PixelRect,
    fonts: &FontBook,
    skip: Option<ObjectId>,
) -> Option<Pixmap> {
    let mut pm = Pixmap::new(area.width, area.height)?;
    #[allow(clippy::cast_precision_loss)]
    let ts = Transform::from_translate(-(area.x as f32), -(area.y as f32));
    draw_objects(&mut pm, doc, ts, fonts, skip);
    Some(pm)
}

fn draw_objects(
    pm: &mut Pixmap,
    doc: &Document,
    ts: Transform,
    fonts: &FontBook,
    skip: Option<ObjectId>,
) {
    let mut scratch: Option<Pixmap> = None;
    for o in doc.objects.iter().filter(|o| Some(o.id) != skip) {
        draw::object(pm, &mut scratch, o, ts, fonts);
    }
}

/// Bounds that cover everything an object paints: its geometry plus stroke, outline, heads
/// and shadow. The editor uses it to size the annotation layer.
pub fn paint_bounds(o: &sc_core::Object) -> Rect {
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
/// as straight (not premultiplied) RGBA.
///
/// # Errors
/// When `base` does not match the canvas size or the visible area is empty.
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
    let (stride, x0, w) = (
        base.width() as usize * 4,
        area.x as usize * 4,
        area.width as usize * 4,
    );
    let mut data = Vec::with_capacity(w * area.height as usize);
    for y in area.y as usize..(area.y + area.height) as usize {
        let row = &base.as_raw()[y * stride + x0..][..w];
        for &[r, g, b, a] in row.as_chunks::<4>().0 {
            let c = tiny_skia::ColorU8::from_rgba(r, g, b, a).premultiply();
            data.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
        }
    }
    let size = IntSize::from_wh(area.width, area.height)
        .ok_or(RenderError::BadSize(area.width, area.height))?;
    let mut pm =
        Pixmap::from_vec(data, size).ok_or(RenderError::BadSize(area.width, area.height))?;
    #[allow(clippy::cast_precision_loss)]
    let ts = Transform::from_translate(-(area.x as f32), -(area.y as f32));
    draw_objects(&mut pm, doc, ts, fonts, None);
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
    fn hidden_and_skipped_objects_are_not_drawn() {
        let mut doc = Document::new(Size::new(20, 20));
        let mut o = Object::new(ObjectKind::Highlight {
            rect: Rect::new(0.0, 0.0, 20.0, 20.0),
        });
        doc.objects.push(o.clone());
        let area = PixelRect::covering(doc.visible_rect(), 20, 20).unwrap();
        let fonts = FontBook::bundled();
        let skipped = render_annotations(&doc, area, &fonts, Some(o.id)).unwrap();
        assert!(skipped.pixels().iter().all(|p| p.alpha() == 0));
        let drawn = render_annotations(&doc, area, &fonts, None).unwrap();
        assert!(drawn.pixels().iter().all(|p| p.alpha() == 255));
        o.hidden = true;
        doc.objects[0] = o;
        let hidden = render_annotations(&doc, area, &fonts, None).unwrap();
        assert!(hidden.pixels().iter().all(|p| p.alpha() == 0));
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
