//! Drawing one annotation object onto a pixmap.

use sc_core::{Color, LineCap, Object, ObjectKind, Point, Rect, ShapeKind, StepSequence, Style};
use tiny_skia::{
    BlendMode, FillRule, LineJoin, Paint, Path, PathBuilder, Pixmap, Stroke, StrokeDash, Transform,
};

use crate::redact::{self, Sources};
use crate::text::{FontBook, Layout};

/// Extra width of the outline drawn under a stroke, in px (2 px on each side).
const OUTLINE_EXTRA: f32 = 4.0;
/// How far a drop shadow is offset, in px.
const SHADOW_OFFSET: f32 = 3.0;
/// Shadow colour: black at about 35 % opacity.
const SHADOW: Color = Color::rgba(0, 0, 0, 90);
/// Padding around text that has a background fill, in px.
pub const TEXT_PADDING: f32 = 6.0;

fn paint(c: Color) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(c.r, c.g, c.b, c.a);
    p
}

fn stroke(width: f32) -> Stroke {
    Stroke {
        width,
        line_cap: tiny_skia::LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    }
}

fn sk_rect(r: Rect) -> Option<tiny_skia::Rect> {
    tiny_skia::Rect::from_xywh(r.x, r.y, r.width.max(0.01), r.height.max(0.01))
}

/// The geometry of one object, ready to paint: stroked paths, filled paths, and text.
#[derive(Default)]
struct Parts {
    /// Paths stroked with the style's stroke width.
    strokes: Vec<Path>,
    /// Closed shapes filled with the stroke colour (arrow heads, dots).
    solid: Vec<Path>,
    /// Paths filled with the style's fill colour, under everything else.
    fills: Vec<Path>,
}

/// Padding between a callout's bubble and its text, in px.
pub const CALLOUT_PADDING: f32 = 12.0;

/// Draws `object` onto `pixmap`. `ts` maps document pixels to pixmap pixels.
/// `scratch` holds a pixmap of the same size, created on first use by an object with opacity
/// below 1 and reused after that.
pub fn object(
    pixmap: &mut Pixmap,
    scratch: &mut Option<Pixmap>,
    o: &Object,
    ts: Transform,
    fonts: &FontBook,
    src: &Sources,
) {
    if o.hidden {
        return;
    }
    // Redaction is always opaque, so a faded blur can never show the pixels it hides; the
    // spotlight carries its own strength.
    if matches!(
        o.kind,
        ObjectKind::Blur { .. } | ObjectKind::Spotlight { .. }
    ) {
        draw(pixmap, o, ts, fonts, src);
        return;
    }
    let opacity = o.style.opacity.clamp(0.0, 1.0);
    if opacity <= 0.0 {
        return;
    }
    if opacity >= 1.0 {
        draw(pixmap, o, ts, fonts, src);
        return;
    }
    // Draw opaque onto the scratch layer, then composite it once, so overlapping parts
    // (outline under stroke, head over shaft) do not show through each other.
    match scratch {
        Some(s) => s.fill(tiny_skia::Color::TRANSPARENT),
        None => *scratch = Pixmap::new(pixmap.width(), pixmap.height()),
    }
    let Some(scratch) = scratch.as_mut() else {
        return;
    };
    draw(scratch, o, ts, fonts, src);
    let blend = match o.kind {
        ObjectKind::Highlight { rect } => redact::highlight_blend(rect, src),
        _ => BlendMode::SourceOver,
    };
    pixmap.draw_pixmap(
        0,
        0,
        scratch.as_ref(),
        &tiny_skia::PixmapPaint {
            opacity,
            blend_mode: blend,
            ..tiny_skia::PixmapPaint::default()
        },
        Transform::identity(),
        None,
    );
}

fn draw(pm: &mut Pixmap, o: &Object, ts: Transform, fonts: &FontBook, src: &Sources) {
    let s = &o.style;
    match &o.kind {
        ObjectKind::Arrow {
            start,
            end,
            control,
        } => vector(pm, s, &line_parts(s, *start, *end, *control), ts, true),
        ObjectKind::Line { start, end } => {
            vector(pm, s, &line_parts(s, *start, *end, None), ts, true);
        }
        ObjectKind::Shape { rect, shape } => {
            let Some(path) = shape_path(*rect, *shape, s.stroke_width) else {
                return;
            };
            let parts = Parts {
                strokes: if s.stroke_width > 0.0 {
                    vec![path.clone()]
                } else {
                    Vec::new()
                },
                fills: vec![path],
                solid: Vec::new(),
            };
            vector(pm, s, &parts, ts, true);
        }
        ObjectKind::Pen { points } => {
            let parts = Parts {
                strokes: pen_path(points).into_iter().collect(),
                ..Parts::default()
            };
            vector(pm, s, &parts, ts, true);
        }
        ObjectKind::Highlight { rect } => {
            if let Some(r) = sk_rect(*rect) {
                let mut p = paint(Color { a: 255, ..s.stroke });
                p.blend_mode = redact::highlight_blend(*rect, src);
                pm.fill_rect(r, &p, ts, None);
            }
        }
        ObjectKind::Text { rect, text } => text_block(pm, s, *rect, text, ts, fonts),
        ObjectKind::Callout { rect, text, tail } => callout(pm, s, *rect, text, *tail, ts, fonts),
        ObjectKind::Step {
            center,
            value,
            sequence,
        } => step(pm, o, *center, *value, *sequence, ts, fonts),
        ObjectKind::Blur { .. } => {
            if !redact::blur(pm, o, ts, src) {
                placeholder(pm, o.bounds(), ts);
            }
        }
        ObjectKind::Magnify { .. } => {
            if !redact::magnify(pm, o, ts, src) {
                placeholder(pm, o.bounds(), ts);
            }
        }
        ObjectKind::Spotlight { .. } => redact::spotlight(pm, o, ts, src),
        // Bitmaps (the captured cursor) are not drawn yet; they show where they are.
        ObjectKind::Image { .. } => placeholder(pm, o.bounds(), ts),
    }
}

/// A freehand stroke, smoothed: quadratic curves through the midpoints of its points.
fn pen_path(points: &[Point]) -> Option<Path> {
    let first = points.first()?;
    let mut pb = PathBuilder::new();
    pb.move_to(first.x, first.y);
    match points {
        [_] => pb.line_to(first.x + 0.01, first.y),
        [_, b] => pb.line_to(b.x, b.y),
        _ => {
            for w in points.windows(2).skip(1) {
                let (c, n) = (w[0], w[1]);
                pb.quad_to(c.x, c.y, f32::midpoint(c.x, n.x), f32::midpoint(c.y, n.y));
            }
            let last = points[points.len() - 1];
            pb.line_to(last.x, last.y);
        }
    }
    pb.finish()
}

/// The bubble of a callout: its rounded box plus a wedge from the box's centre to `tail`,
/// as one path (both wound the same way, so the overlap fills once).
pub fn callout_path(rect: Rect, tail: Point) -> Option<Path> {
    let radius = 10.0_f32.min(rect.width / 2.0).min(rect.height / 2.0);
    let mut pb = PathBuilder::new();
    let body = rounded_rect(rect, radius)?;
    pb.push_path(&body);
    let c = Point::new(rect.x + rect.width / 2.0, rect.y + rect.height / 2.0);
    if !rect.contains(tail)
        && let Some((ux, uy)) = unit(c, tail)
    {
        let half = (rect.width.min(rect.height) * 0.18).clamp(5.0, 24.0);
        let (a, b) = (
            Point::new(c.x - uy * half, c.y + ux * half),
            Point::new(c.x + uy * half, c.y - ux * half),
        );
        // The rounded box runs clockwise on screen (y down); wind the wedge the same way.
        let cross = (b.x - a.x) * (tail.y - a.y) - (b.y - a.y) * (tail.x - a.x);
        let (a, b) = if cross > 0.0 { (a, b) } else { (b, a) };
        pb.move_to(a.x, a.y);
        pb.line_to(b.x, b.y);
        pb.line_to(tail.x, tail.y);
        pb.close();
    }
    pb.finish()
}

fn callout(
    pm: &mut Pixmap,
    s: &Style,
    rect: Rect,
    text: &str,
    tail: Point,
    ts: Transform,
    fonts: &FontBook,
) {
    let Some(path) = callout_path(rect, tail) else {
        return;
    };
    if s.shadow {
        let sts = ts.pre_translate(SHADOW_OFFSET, SHADOW_OFFSET);
        pm.fill_path(&path, &paint(SHADOW), FillRule::Winding, sts, None);
    }
    // The edge is stroked at twice its width under the fill, so only its outer half shows and
    // the wedge's inner lines are covered.
    if let Some(edge) = s.outline
        && s.stroke_width > 0.0
    {
        pm.stroke_path(&path, &paint(edge), &stroke(s.stroke_width * 2.0), ts, None);
    }
    if s.fill.a > 0 {
        pm.fill_path(&path, &paint(s.fill), FillRule::Winding, ts, None);
    }
    let inner = Rect::new(
        rect.x + CALLOUT_PADDING,
        rect.y + CALLOUT_PADDING,
        (rect.width - 2.0 * CALLOUT_PADDING).max(1.0),
        (rect.height - 2.0 * CALLOUT_PADDING).max(1.0),
    );
    let plain = Style {
        fill: Color::TRANSPARENT,
        shadow: false,
        ..s.clone()
    };
    text_block(pm, &plain, inner, text, ts, fonts);
}

/// A step badge: a disc in the stroke colour with its label in white or black, whichever
/// reads better.
#[allow(clippy::many_single_char_names)]
fn step(
    pm: &mut Pixmap,
    o: &Object,
    center: Point,
    value: u32,
    sequence: StepSequence,
    ts: Transform,
    fonts: &FontBook,
) {
    let s = &o.style;
    let r = o.step_diameter() / 2.0;
    let Some(disc) = PathBuilder::from_circle(center.x, center.y, r) else {
        return;
    };
    if s.shadow {
        let sts = ts.pre_translate(SHADOW_OFFSET * 0.6, SHADOW_OFFSET * 0.6);
        pm.fill_path(&disc, &paint(SHADOW), FillRule::Winding, sts, None);
    }
    if let Some(c) = s.outline {
        pm.stroke_path(&disc, &paint(c), &stroke(OUTLINE_EXTRA), ts, None);
    }
    pm.fill_path(&disc, &paint(s.stroke), FillRule::Winding, ts, None);
    let luma = 0.299 * f32::from(s.stroke.r)
        + 0.587 * f32::from(s.stroke.g)
        + 0.114 * f32::from(s.stroke.b);
    let ink = if luma > 165.0 {
        Color::rgb(0x11, 0x11, 0x11)
    } else {
        Color::WHITE
    };
    let label = sequence.label(value);
    let size = s.font_size.max(1.0) * if label.chars().count() > 2 { 0.75 } else { 1.0 };
    let layout = Layout::new(fonts, &s.font_family, s.bold, size, &label, f32::MAX);
    let (w, h) = layout.size();
    if let Some(path) = layout.path(center.x - w / 2.0, center.y - h / 2.0) {
        let p = paint(ink);
        pm.fill_path(&path, &p, FillRule::Winding, ts, None);
        if layout.fake_bold() {
            pm.stroke_path(&path, &p, &stroke(size * 0.04), ts, None);
        }
    }
}

/// Paints `parts` in order: shadow, fill, outline, stroke and solid shapes.
fn vector(pm: &mut Pixmap, s: &Style, parts: &Parts, ts: Transform, outline: bool) {
    let w = s.stroke_width.max(0.0);
    if s.shadow {
        let sts = ts.pre_translate(SHADOW_OFFSET, SHADOW_OFFSET);
        let sp = paint(SHADOW);
        if s.fill.a > 0 {
            for p in &parts.fills {
                pm.fill_path(p, &sp, FillRule::Winding, sts, None);
            }
        }
        for p in &parts.strokes {
            pm.stroke_path(p, &sp, &stroke(w), sts, None);
        }
        for p in &parts.solid {
            pm.fill_path(p, &sp, FillRule::Winding, sts, None);
        }
    }
    if s.fill.a > 0 {
        for p in &parts.fills {
            pm.fill_path(p, &paint(s.fill), FillRule::Winding, ts, None);
        }
    }
    if outline && let Some(c) = s.outline {
        let op = paint(c);
        for p in &parts.strokes {
            pm.stroke_path(p, &op, &stroke(w + OUTLINE_EXTRA), ts, None);
        }
        for p in &parts.solid {
            pm.stroke_path(p, &op, &stroke(OUTLINE_EXTRA), ts, None);
        }
    }
    let sp = paint(s.stroke);
    if w > 0.0 {
        for p in &parts.strokes {
            pm.stroke_path(p, &sp, &stroke(w), ts, None);
        }
    }
    for p in &parts.solid {
        pm.fill_path(p, &sp, FillRule::Winding, ts, None);
    }
}

/// Length of an arrow head for a given stroke width.
pub fn head_length(stroke_width: f32) -> f32 {
    (stroke_width * 3.0 + 6.0).max(10.0)
}

fn unit(from: Point, to: Point) -> Option<(f32, f32)> {
    let (dx, dy) = (to.x - from.x, to.y - from.y);
    let len = dx.hypot(dy);
    (len > 1e-3).then(|| (dx / len, dy / len))
}

/// The shaft, heads and dots of an arrow or line. A head points along the curve's tangent at
/// its end; the shaft stops inside the head so its round cap does not poke out of the tip.
fn line_parts(s: &Style, start: Point, end: Point, control: Option<Point>) -> Parts {
    let w = s.stroke_width.max(0.5);
    let len = head_length(w);
    let mut parts = Parts::default();
    let mut shaft_start = start;
    let mut shaft_end = end;
    let total = (end.x - start.x).hypot(end.y - start.y);
    // Heads take at most 40 % of the arrow each so very short arrows still show a shaft.
    let head_len = len.min(total * 0.4);
    // A head points along the curve's tangent: from the control point, unless the control
    // sits on the tip, in which case the chord gives the direction.
    let toward = |tip: Point, other: Point| {
        control
            .filter(|c| (c.x - tip.x).hypot(c.y - tip.y) > 1e-3)
            .unwrap_or(other)
    };
    for (cap, tip, from, shaft) in [
        (s.end_cap, end, toward(end, start), &mut shaft_end),
        (s.start_cap, start, toward(start, end), &mut shaft_start),
    ] {
        match cap {
            LineCap::None => {}
            LineCap::Arrow => {
                let Some((ux, uy)) = unit(from, tip) else {
                    continue;
                };
                let base = Point::new(tip.x - ux * head_len, tip.y - uy * head_len);
                let half = head_len * 0.5;
                let mut pb = PathBuilder::new();
                pb.move_to(tip.x, tip.y);
                pb.line_to(base.x - uy * half, base.y + ux * half);
                pb.line_to(base.x + uy * half, base.y - ux * half);
                pb.close();
                parts.solid.extend(pb.finish());
                *shaft = Point::new(tip.x - ux * head_len * 0.7, tip.y - uy * head_len * 0.7);
            }
            LineCap::Dot => {
                let r = w * 1.5;
                parts
                    .solid
                    .extend(PathBuilder::from_circle(tip.x, tip.y, r));
            }
        }
    }
    let mut pb = PathBuilder::new();
    pb.move_to(shaft_start.x, shaft_start.y);
    match control {
        Some(c) => pb.quad_to(c.x, c.y, shaft_end.x, shaft_end.y),
        None => pb.line_to(shaft_end.x, shaft_end.y),
    }
    parts.strokes.extend(pb.finish());
    parts
}

fn shape_path(r: Rect, shape: ShapeKind, stroke_width: f32) -> Option<Path> {
    let rect = sk_rect(r)?;
    match shape {
        ShapeKind::Rectangle => Some(PathBuilder::from_rect(rect)),
        ShapeKind::Ellipse => PathBuilder::from_oval(rect),
        ShapeKind::RoundedRectangle => {
            let radius = (stroke_width * 2.0)
                .max(10.0)
                .min(r.width / 2.0)
                .min(r.height / 2.0);
            rounded_rect(r, radius)
        }
    }
}

/// A rectangle with circular corners of `radius`, built from quadratic approximations.
pub fn rounded_rect(r: Rect, radius: f32) -> Option<Path> {
    let (x0, y0, x1, y1) = (r.x, r.y, r.right(), r.bottom());
    let k = radius;
    let mut pb = PathBuilder::new();
    pb.move_to(x0 + k, y0);
    pb.line_to(x1 - k, y0);
    pb.quad_to(x1, y0, x1, y0 + k);
    pb.line_to(x1, y1 - k);
    pb.quad_to(x1, y1, x1 - k, y1);
    pb.line_to(x0 + k, y1);
    pb.quad_to(x0, y1, x0, y1 - k);
    pb.line_to(x0, y0 + k);
    pb.quad_to(x0, y0, x0 + k, y0);
    pb.close();
    pb.finish()
}

fn text_block(pm: &mut Pixmap, s: &Style, rect: Rect, text: &str, ts: Transform, fonts: &FontBook) {
    let pad = if s.fill.a > 0 { TEXT_PADDING } else { 0.0 };
    if s.fill.a > 0
        && let Some(bg) = rounded_rect(rect, 6.0_f32.min(rect.width / 2.0).min(rect.height / 2.0))
    {
        if s.shadow {
            let sts = ts.pre_translate(SHADOW_OFFSET, SHADOW_OFFSET);
            pm.fill_path(&bg, &paint(SHADOW), FillRule::Winding, sts, None);
        }
        pm.fill_path(&bg, &paint(s.fill), FillRule::Winding, ts, None);
    }
    let layout = Layout::new(
        fonts,
        &s.font_family,
        s.bold,
        s.font_size.max(1.0),
        text,
        (rect.width - 2.0 * pad).max(1.0),
    );
    let Some(path) = layout.path(rect.x + pad, rect.y + pad) else {
        return;
    };
    let fp = paint(s.stroke);
    if s.shadow && s.fill.a == 0 {
        let sts = ts.pre_translate(SHADOW_OFFSET * 0.5, SHADOW_OFFSET * 0.5);
        pm.fill_path(&path, &paint(SHADOW), FillRule::Winding, sts, None);
    }
    pm.fill_path(&path, &fp, FillRule::Winding, ts, None);
    if layout.fake_bold() {
        pm.stroke_path(&path, &fp, &stroke(s.font_size * 0.04), ts, None);
    }
}

/// A dashed grey box for object kinds this build cannot draw yet.
fn placeholder(pm: &mut Pixmap, r: Rect, ts: Transform) {
    let Some(rect) = sk_rect(r) else { return };
    let path = PathBuilder::from_rect(rect);
    let mut st = stroke(2.0);
    st.dash = StrokeDash::new(vec![6.0, 4.0], 0.0);
    pm.stroke_path(
        &path,
        &paint(Color::rgba(128, 128, 128, 200)),
        &st,
        ts,
        None,
    );
}

/// The size `text` needs when wrapped at `max_width`, including the padding that a background
/// fill adds; used by the editor to size text boxes.
pub fn measure_text(fonts: &FontBook, s: &Style, text: &str, max_width: f32) -> (f32, f32) {
    let pad = if s.fill.a > 0 { TEXT_PADDING } else { 0.0 };
    let layout = Layout::new(
        fonts,
        &s.font_family,
        s.bold,
        s.font_size.max(1.0),
        text,
        (max_width - 2.0 * pad).max(1.0),
    );
    let (w, h) = layout.size();
    (w + 2.0 * pad, h + 2.0 * pad)
}
