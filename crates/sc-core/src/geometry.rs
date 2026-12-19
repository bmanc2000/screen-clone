//! Geometry in base-image pixel coordinates.

use serde::{Deserialize, Serialize};

/// A point in base-image pixels. `x` grows right, `y` grows down.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }

    /// Returns this point moved by `dx`, `dy`.
    #[must_use]
    pub fn offset(self, dx: f32, dy: f32) -> Self {
        Self::new(self.x + dx, self.y + dy)
    }
}

/// A size in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

impl Size {
    pub const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    /// True when either side is zero.
    pub const fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }
}

/// An axis-aligned rectangle. Constructors normalise to non-negative width and height;
/// values read from a file are checked with [`Rect::is_valid`] (see `Document::validate`).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    /// Builds a rectangle from position and size; negative sizes are normalised.
    pub fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self::from_points(Point::new(x, y), Point::new(x + width, y + height))
    }

    /// Builds the rectangle spanning two corners given in any order, as a drag produces.
    pub fn from_points(a: Point, b: Point) -> Self {
        let (x0, x1) = if a.x <= b.x { (a.x, b.x) } else { (b.x, a.x) };
        let (y0, y1) = if a.y <= b.y { (a.y, b.y) } else { (b.y, a.y) };
        Self {
            x: x0,
            y: y0,
            width: x1 - x0,
            height: y1 - y0,
        }
    }

    /// True when every field is finite and the size is non-negative.
    pub fn is_valid(&self) -> bool {
        [self.x, self.y, self.width, self.height]
            .iter()
            .all(|v| v.is_finite())
            && self.width >= 0.0
            && self.height >= 0.0
    }

    pub fn right(&self) -> f32 {
        self.x + self.width
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }

    /// True when `p` lies inside or on the edge.
    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.x && p.x <= self.right() && p.y >= self.y && p.y <= self.bottom()
    }

    /// The overlap of two rectangles, or `None` when they do not overlap.
    pub fn intersect(&self, other: &Rect) -> Option<Rect> {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = self.right().min(other.right());
        let y1 = self.bottom().min(other.bottom());
        (x1 > x0 && y1 > y0).then(|| Rect::new(x0, y0, x1 - x0, y1 - y0))
    }

    /// The smallest rectangle containing both.
    #[must_use]
    pub fn union(&self, other: &Rect) -> Rect {
        Rect::from_points(
            Point::new(self.x.min(other.x), self.y.min(other.y)),
            Point::new(
                self.right().max(other.right()),
                self.bottom().max(other.bottom()),
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn from_points_normalises_any_drag_direction() {
        let r = Rect::from_points(Point::new(10.0, 20.0), Point::new(2.0, 5.0));
        assert_eq!(
            r,
            Rect {
                x: 2.0,
                y: 5.0,
                width: 8.0,
                height: 15.0
            }
        );
    }

    #[test]
    fn intersect_of_disjoint_rects_is_none() {
        let a = Rect::new(0.0, 0.0, 10.0, 10.0);
        let b = Rect::new(20.0, 20.0, 5.0, 5.0);
        assert!(a.intersect(&b).is_none());
    }

    #[test]
    fn intersect_of_overlapping_rects() {
        let a = Rect::new(0.0, 0.0, 10.0, 10.0);
        let b = Rect::new(5.0, 5.0, 10.0, 10.0);
        assert_eq!(a.intersect(&b), Some(Rect::new(5.0, 5.0, 5.0, 5.0)));
    }

    #[test]
    fn contains_includes_edges() {
        let r = Rect::new(0.0, 0.0, 10.0, 10.0);
        assert!(r.contains(Point::new(10.0, 0.0)));
        assert!(!r.contains(Point::new(10.1, 0.0)));
    }

    #[test]
    fn empty_size() {
        assert!(Size::new(0, 5).is_empty());
        assert!(!Size::new(1, 1).is_empty());
    }

    #[test]
    fn validity_rejects_nan_inf_and_negative_size() {
        assert!(Rect::new(0.0, 0.0, 1.0, 1.0).is_valid());
        assert!(!Rect::new(f32::NAN, 0.0, 1.0, 1.0).is_valid());
        assert!(!Rect::new(0.0, f32::INFINITY, 1.0, 1.0).is_valid());
        assert!(
            !Rect {
                x: 0.0,
                y: 0.0,
                width: -1.0,
                height: 1.0
            }
            .is_valid()
        );
    }

    proptest! {
        #[test]
        fn constructed_rects_from_finite_points_are_valid(ax in -1e6f32..1e6, ay in -1e6f32..1e6, bx in -1e6f32..1e6, by in -1e6f32..1e6) {
            prop_assert!(Rect::from_points(Point::new(ax, ay), Point::new(bx, by)).is_valid());
        }

        #[test]
        fn any_non_finite_input_is_invalid(v in prop_oneof![Just(f32::NAN), Just(f32::INFINITY), Just(f32::NEG_INFINITY)], which in 0usize..4) {
            let mut f = [0.0f32, 0.0, 1.0, 1.0];
            f[which] = v;
            let r = Rect { x: f[0], y: f[1], width: f[2], height: f[3] };
            prop_assert!(!r.is_valid());
        }

        #[test]
        fn rect_sizes_are_never_negative(ax in -1e4f32..1e4, ay in -1e4f32..1e4, bx in -1e4f32..1e4, by in -1e4f32..1e4) {
            let r = Rect::from_points(Point::new(ax, ay), Point::new(bx, by));
            prop_assert!(r.width >= 0.0 && r.height >= 0.0);
        }

        #[test]
        fn union_contains_both(ax in -1e3f32..1e3, ay in -1e3f32..1e3, aw in 0f32..1e3, ah in 0f32..1e3,
                               bx in -1e3f32..1e3, by in -1e3f32..1e3, bw in 0f32..1e3, bh in 0f32..1e3) {
            let a = Rect::new(ax, ay, aw, ah);
            let b = Rect::new(bx, by, bw, bh);
            // Inflate by a rounding tolerance: x + (x1 - x) is not always exactly x1 in f32.
            let u = a.union(&b);
            let u = Rect::new(u.x - 1e-3, u.y - 1e-3, u.width + 2e-3, u.height + 2e-3);
            prop_assert!(u.contains(Point::new(a.x, a.y)) && u.contains(Point::new(b.right(), b.bottom())));
        }
    }
}
