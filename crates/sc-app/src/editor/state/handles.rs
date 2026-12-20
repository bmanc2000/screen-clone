//! Grab points on the selected object, dragging them and hit-testing objects.

use sc_core::{Object, ObjectKind, Point, Rect};

/// A grab point on the selected object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handle {
    /// One of the eight bounding-box handles: x and y say which edge moves
    /// (-1 left/top, 0 none, 1 right/bottom).
    Box {
        x: i8,
        y: i8,
    },
    /// An arrow or line end.
    Start,
    End,
    /// The bend point of an arrow (its curve's midpoint).
    Bend,
    /// The tip of a callout's tail.
    Tail,
}

impl Handle {
    pub const BOX: [Handle; 8] = [
        Handle::Box { x: -1, y: -1 },
        Handle::Box { x: 0, y: -1 },
        Handle::Box { x: 1, y: -1 },
        Handle::Box { x: 1, y: 0 },
        Handle::Box { x: 1, y: 1 },
        Handle::Box { x: 0, y: 1 },
        Handle::Box { x: -1, y: 1 },
        Handle::Box { x: -1, y: 0 },
    ];
}

/// The handles of `o` and where they are.
pub fn handles(o: &Object) -> Vec<(Handle, Point)> {
    match &o.kind {
        ObjectKind::Arrow {
            start,
            end,
            control,
        } => vec![
            (Handle::Start, *start),
            (Handle::End, *end),
            (Handle::Bend, curve_mid(*start, *end, *control)),
        ],
        ObjectKind::Line { start, end } => vec![(Handle::Start, *start), (Handle::End, *end)],
        ObjectKind::Step { .. } => Vec::new(),
        ObjectKind::Callout { rect, tail, .. } => {
            let mut v = box_handles(*rect);
            v.push((Handle::Tail, *tail));
            v
        }
        _ => box_handles(o.bounds()),
    }
}

/// The eight handles around `b`.
fn box_handles(b: Rect) -> Vec<(Handle, Point)> {
    Handle::BOX
        .iter()
        .map(|h| {
            let Handle::Box { x, y } = *h else {
                unreachable!()
            };
            let px = b.x + b.width * f32::from(x + 1) / 2.0;
            let py = b.y + b.height * f32::from(y + 1) / 2.0;
            (*h, Point::new(px, py))
        })
        .collect()
}

/// The point halfway along a straight or quadratic arrow.
pub fn curve_mid(start: Point, end: Point, control: Option<Point>) -> Point {
    match control {
        Some(c) => Point::new(
            0.25 * start.x + 0.5 * c.x + 0.25 * end.x,
            0.25 * start.y + 0.5 * c.y + 0.25 * end.y,
        ),
        None => Point::new(f32::midpoint(start.x, end.x), f32::midpoint(start.y, end.y)),
    }
}

/// `origin` with `handle` dragged to `p`.
pub fn drag_handle(origin: &Object, handle: Handle, p: Point) -> Object {
    let mut o = origin.clone();
    match (&mut o.kind, handle) {
        (ObjectKind::Arrow { start, .. } | ObjectKind::Line { start, .. }, Handle::Start) => {
            *start = p;
        }
        (ObjectKind::Arrow { end, .. } | ObjectKind::Line { end, .. }, Handle::End) => *end = p,
        (
            ObjectKind::Arrow {
                start,
                end,
                control,
            },
            Handle::Bend,
        ) => {
            // Choose the control point so the curve passes through `p` at its midpoint.
            *control = Some(Point::new(
                2.0 * p.x - f32::midpoint(start.x, end.x),
                2.0 * p.y - f32::midpoint(start.y, end.y),
            ));
        }
        (ObjectKind::Callout { tail, .. }, Handle::Tail) => *tail = p,
        (ObjectKind::Callout { rect, .. }, Handle::Box { x, y }) => {
            // The bubble resizes; the tail stays where it points.
            *rect = moved_box(*rect, x, y, p);
        }
        (_, Handle::Box { x, y }) => {
            let b = origin.bounds();
            let (mut x0, mut y0, mut x1, mut y1) = (b.x, b.y, b.right(), b.bottom());
            match x {
                -1 => x0 = p.x,
                1 => x1 = p.x,
                _ => {}
            }
            match y {
                -1 => y0 = p.y,
                1 => y1 = p.y,
                _ => {}
            }
            return origin.with_bounds(Rect::from_points(Point::new(x0, y0), Point::new(x1, y1)));
        }
        _ => {}
    }
    o
}

/// `b` with the edges a box handle `(x, y)` names moved to `p`.
fn moved_box(b: Rect, x: i8, y: i8, p: Point) -> Rect {
    let (mut x0, mut y0, mut x1, mut y1) = (b.x, b.y, b.right(), b.bottom());
    match x {
        -1 => x0 = p.x,
        1 => x1 = p.x,
        _ => {}
    }
    match y {
        -1 => y0 = p.y,
        1 => y1 = p.y,
        _ => {}
    }
    Rect::from_points(Point::new(x0, y0), Point::new(x1, y1))
}

/// Distance from `p` to the segment `a`–`b`.
fn segment_distance(p: Point, a: Point, b: Point) -> f32 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 {
        (((p.x - a.x) * dx + (p.y - a.y) * dy) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (p.x - (a.x + t * dx)).hypot(p.y - (a.y + t * dy))
}

fn grown(r: Rect, by: f32) -> Rect {
    Rect {
        x: r.x - by,
        y: r.y - by,
        width: (r.width + 2.0 * by).max(0.0),
        height: (r.height + 2.0 * by).max(0.0),
    }
}

/// Whether `p` is on `o`, with `tol` document pixels of slack. Lines, arrows and pen strokes
/// are hit along their stroke, steps on their disc, callouts on the bubble or tail,
/// spotlights on their edge; everything else anywhere inside its bounds.
pub fn hits(o: &Object, p: Point, tol: f32) -> bool {
    let reach = o.style.stroke_width / 2.0 + tol;
    match &o.kind {
        ObjectKind::Arrow {
            start,
            end,
            control: Some(c),
        } => {
            const STEPS: u8 = 24;
            let at = |t: f32| {
                let u = 1.0 - t;
                Point::new(
                    u * u * start.x + 2.0 * u * t * c.x + t * t * end.x,
                    u * u * start.y + 2.0 * u * t * c.y + t * t * end.y,
                )
            };
            (0..STEPS).any(|i| {
                let (t0, t1) = (
                    f32::from(i) / f32::from(STEPS),
                    f32::from(i + 1) / f32::from(STEPS),
                );
                segment_distance(p, at(t0), at(t1)) <= reach
            })
        }
        ObjectKind::Arrow { start, end, .. } | ObjectKind::Line { start, end } => {
            segment_distance(p, *start, *end) <= reach
        }
        ObjectKind::Pen { points } => match points.as_slice() {
            [] => false,
            [a] => segment_distance(p, *a, *a) <= reach,
            pts => pts
                .windows(2)
                .any(|w| segment_distance(p, w[0], w[1]) <= reach),
        },
        ObjectKind::Step { center, .. } => {
            (p.x - center.x).hypot(p.y - center.y) <= o.step_diameter() / 2.0 + tol
        }
        ObjectKind::Callout { rect, tail, .. } => {
            let c = Point::new(rect.x + rect.width / 2.0, rect.y + rect.height / 2.0);
            grown(*rect, tol).contains(p) || segment_distance(p, c, *tail) <= tol + 6.0
        }
        // Only a spotlight's edge picks it, so what it highlights stays clickable.
        ObjectKind::Spotlight { rect, .. } => {
            let edge = tol + 4.0;
            grown(*rect, edge).contains(p) && !grown(*rect, -edge).contains(p)
        }
        _ => {
            let b = o.bounds();
            Rect::new(
                b.x - reach,
                b.y - reach,
                b.width + 2.0 * reach,
                b.height + 2.0 * reach,
            )
            .contains(p)
        }
    }
}
