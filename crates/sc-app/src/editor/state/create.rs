//! The objects the drawing tools make.

use sc_core::{Object, ObjectKind, Point, Rect, Size};

use super::EditorState;
use super::tools::Tool;

/// Most points one pen stroke keeps while drawing (well under the file limit).
pub const MAX_PEN_DRAW_POINTS: usize = 20_000;
/// Gap between the magnified area and its lens, in document pixels.
const LENS_GAP: f32 = 16.0;

impl EditorState {
    /// The object a drag from `a` to `b` draws with the current tool (arrow by default).
    pub(super) fn new_object(&self, a: Point, b: Point) -> Object {
        let r = Rect::from_points(a, b);
        let opts = &self.tool_opts;
        let kind = match self.tool {
            Tool::Shape => ObjectKind::Shape {
                rect: r,
                shape: opts.shape,
            },
            Tool::Highlight => ObjectKind::Highlight { rect: r },
            Tool::Blur => ObjectKind::Blur {
                rect: r,
                radius: opts.blur,
                pixelate: opts.pixelate,
            },
            Tool::Spotlight => ObjectKind::Spotlight {
                rect: r,
                dim: opts.dim,
            },
            Tool::Magnify => ObjectKind::Magnify {
                source: r,
                rect: lens_for(r, opts.zoom, self.doc.canvas),
                circle: opts.circle,
            },
            _ => ObjectKind::Arrow {
                start: a,
                end: b,
                control: None,
            },
        };
        let style = self
            .tool
            .slot()
            .map_or_else(sc_core::Style::default, |s| self.styles.get(s).clone());
        Object {
            style,
            ..Object::new(kind)
        }
    }
}

/// Where a magnifier of `source` at `zoom` goes: beside it, to the right if it fits on the
/// canvas, else to the left, vertically centred on it.
pub fn lens_for(source: Rect, zoom: f32, canvas: Size) -> Rect {
    let (w, h) = (source.width * zoom, source.height * zoom);
    #[allow(clippy::cast_precision_loss)]
    let cw = canvas.width as f32;
    let x = if source.right() + LENS_GAP + w <= cw || source.x - LENS_GAP - w < 0.0 {
        source.right() + LENS_GAP
    } else {
        source.x - LENS_GAP - w
    };
    let y = source.y + source.height / 2.0 - h / 2.0;
    Rect::new(x, y, w, h)
}

/// `source` scaled about its centre so the lens `rect` shows it at `zoom`.
pub fn source_for_zoom(source: Rect, rect: Rect, zoom: f32) -> Rect {
    let z = zoom.max(0.01);
    let (w, h) = (rect.width / z, rect.height / z);
    let c = Point::new(
        source.x + source.width / 2.0,
        source.y + source.height / 2.0,
    );
    Rect::new(c.x - w / 2.0, c.y - h / 2.0, w, h)
}

/// The zoom a magnifier shows: lens width over source width.
pub fn zoom_of(source: Rect, rect: Rect) -> f32 {
    if source.width > f32::EPSILON {
        rect.width / source.width
    } else {
        1.0
    }
}

/// Drops pen points that lie within `tol` of the line through their neighbours
/// (Ramer–Douglas–Peucker), keeping the first and last.
pub fn simplify(points: &[Point], tol: f32) -> Vec<Point> {
    if points.len() < 3 {
        return points.to_vec();
    }
    let mut keep = vec![false; points.len()];
    keep[0] = true;
    keep[points.len() - 1] = true;
    let mut stack = vec![(0, points.len() - 1)];
    while let Some((a, b)) = stack.pop() {
        let (pa, pb) = (points[a], points[b]);
        let (dx, dy) = (pb.x - pa.x, pb.y - pa.y);
        let len = dx.hypot(dy);
        let mut far = (0.0, a);
        for (i, p) in points.iter().enumerate().take(b).skip(a + 1) {
            let d = if len > f32::EPSILON {
                ((p.x - pa.x) * dy - (p.y - pa.y) * dx).abs() / len
            } else {
                (p.x - pa.x).hypot(p.y - pa.y)
            };
            if d > far.0 {
                far = (d, i);
            }
        }
        if far.0 > tol {
            keep[far.1] = true;
            stack.push((a, far.1));
            stack.push((far.1, b));
        }
    }
    points
        .iter()
        .zip(keep)
        .filter_map(|(p, k)| k.then_some(*p))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lens_goes_beside_the_source_and_inside_the_canvas_when_it_can() {
        let canvas = Size::new(400, 300);
        let right = lens_for(Rect::new(10.0, 100.0, 20.0, 20.0), 2.0, canvas);
        assert_eq!(right, Rect::new(46.0, 90.0, 40.0, 40.0));
        let left = lens_for(Rect::new(370.0, 100.0, 20.0, 20.0), 2.0, canvas);
        assert!(left.right() <= 370.0);
        let src = source_for_zoom(Rect::new(0.0, 0.0, 20.0, 20.0), right, 4.0);
        assert_eq!(src, Rect::new(5.0, 5.0, 10.0, 10.0));
        assert!((zoom_of(src, right) - 4.0).abs() < 1e-5);
    }

    #[test]
    fn simplify_keeps_corners_and_drops_straight_runs() {
        let pts: Vec<Point> = (0..=10)
            .map(|i| {
                #[allow(clippy::cast_precision_loss)]
                let x = i as f32;
                Point::new(x, 0.0)
            })
            .chain([Point::new(10.0, 10.0)])
            .collect();
        assert_eq!(
            simplify(&pts, 0.5),
            vec![
                Point::new(0.0, 0.0),
                Point::new(10.0, 0.0),
                Point::new(10.0, 10.0)
            ]
        );
    }
}
