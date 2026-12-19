//! Integer geometry in physical virtual-desktop pixels, and the mapping between those pixels and
//! the logical points of an overlay window that covers one monitor.
//!
//! Windows places every monitor in one "virtual desktop" coordinate space measured in physical
//! pixels. The primary monitor's top-left corner is `(0, 0)`; other monitors may sit at negative
//! coordinates. All capture maths works in this space so that monitors with different DPI scales
//! line up exactly.

/// A point in physical virtual-desktop pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct PxPoint {
    pub x: i32,
    pub y: i32,
}

impl PxPoint {
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }

    /// This point moved by `dx`, `dy`, saturating at the `i32` limits.
    #[must_use]
    pub const fn offset(self, dx: i32, dy: i32) -> Self {
        Self::new(self.x.saturating_add(dx), self.y.saturating_add(dy))
    }
}

/// An axis-aligned rectangle in physical pixels. `x`, `y` is the top-left pixel; the right and
/// bottom edges are exclusive, so a rectangle at `(0, 0)` with width 10 covers columns `0..10`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct PxRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl PxRect {
    pub const fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// The rectangle with the given edges, given in any order (right and bottom exclusive).
    pub fn from_edges(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        let (l, r) = (left.min(right), left.max(right));
        let (t, b) = (top.min(bottom), top.max(bottom));
        Self::new(l, t, l.abs_diff(r), t.abs_diff(b))
    }

    /// The rectangle spanned by two drag corners given in any order.
    pub fn from_corners(a: PxPoint, b: PxPoint) -> Self {
        Self::from_edges(a.x, a.y, b.x, b.y)
    }

    /// Exclusive right edge.
    pub fn right(&self) -> i32 {
        self.x.saturating_add_unsigned(self.width)
    }

    /// Exclusive bottom edge.
    pub fn bottom(&self) -> i32 {
        self.y.saturating_add_unsigned(self.height)
    }

    pub const fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    /// Number of pixels covered.
    pub const fn area(&self) -> u64 {
        self.width as u64 * self.height as u64
    }

    /// True when the pixel at `p` lies inside the rectangle.
    pub fn contains(&self, p: PxPoint) -> bool {
        p.x >= self.x && p.x < self.right() && p.y >= self.y && p.y < self.bottom()
    }

    /// The overlap of two rectangles, or `None` when they do not overlap.
    pub fn intersect(&self, other: &PxRect) -> Option<PxRect> {
        let l = self.x.max(other.x);
        let t = self.y.max(other.y);
        let r = self.right().min(other.right());
        let b = self.bottom().min(other.bottom());
        (l < r && t < b).then(|| PxRect::from_edges(l, t, r, b))
    }

    /// The smallest rectangle containing both.
    #[must_use]
    pub fn union(&self, other: &PxRect) -> PxRect {
        PxRect::from_edges(
            self.x.min(other.x),
            self.y.min(other.y),
            self.right().max(other.right()),
            self.bottom().max(other.bottom()),
        )
    }

    /// This rectangle moved by `dx`, `dy`.
    #[must_use]
    pub fn translate(&self, dx: i32, dy: i32) -> PxRect {
        PxRect::new(
            self.x.saturating_add(dx),
            self.y.saturating_add(dy),
            self.width,
            self.height,
        )
    }

    /// Moves the rectangle (keeping its size where possible) so it lies inside `bounds`.
    /// A rectangle larger than `bounds` is shrunk to fit.
    #[must_use]
    pub fn shift_inside(&self, bounds: &PxRect) -> PxRect {
        let width = self.width.min(bounds.width);
        let height = self.height.min(bounds.height);
        let max_x = bounds.right().saturating_sub_unsigned(width);
        let max_y = bounds.bottom().saturating_sub_unsigned(height);
        PxRect::new(
            self.x.clamp(bounds.x, max_x),
            self.y.clamp(bounds.y, max_y),
            width,
            height,
        )
    }

    /// The part of this rectangle inside `bounds`; empty (at the nearest edge) when outside.
    #[must_use]
    pub fn clamp_to(&self, bounds: &PxRect) -> PxRect {
        self.intersect(bounds).unwrap_or_else(|| {
            let p = clamp_point(PxPoint::new(self.x, self.y), bounds);
            PxRect::new(p.x, p.y, 0, 0)
        })
    }

    /// True when every edge is within `tolerance` pixels of `other`'s.
    pub fn approx_eq(&self, other: &PxRect, tolerance: u32) -> bool {
        self.x.abs_diff(other.x) <= tolerance
            && self.y.abs_diff(other.y) <= tolerance
            && self.right().abs_diff(other.right()) <= tolerance
            && self.bottom().abs_diff(other.bottom()) <= tolerance
    }

    /// Centre pixel (rounded towards the top-left).
    pub fn center(&self) -> PxPoint {
        PxPoint::new(
            self.x.saturating_add_unsigned(self.width / 2),
            self.y.saturating_add_unsigned(self.height / 2),
        )
    }
}

/// `p` clamped to the pixels of `bounds` (so the result is inside unless `bounds` is empty).
pub fn clamp_point(p: PxPoint, bounds: &PxRect) -> PxPoint {
    let max_x = (bounds.right() - 1).max(bounds.x);
    let max_y = (bounds.bottom() - 1).max(bounds.y);
    PxPoint::new(p.x.clamp(bounds.x, max_x), p.y.clamp(bounds.y, max_y))
}

/// Maps between a monitor's physical pixels and the logical points of a window that covers the
/// whole monitor, such as a fullscreen overlay. The scale is derived from the window's actual size
/// in points rather than the reported DPI, so it stays right whatever zoom the UI applies.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MonitorMapping {
    /// The monitor in virtual-desktop pixels.
    pub monitor: PxRect,
    /// Physical pixels per logical point.
    pub scale: f32,
}

impl MonitorMapping {
    /// Mapping for a window of `points_width` logical points that covers `monitor`.
    pub fn new(monitor: PxRect, points_width: f32) -> Self {
        #[allow(clippy::cast_precision_loss)] // monitor widths are far below 2^24
        let scale = if points_width > 0.0 {
            monitor.width as f32 / points_width
        } else {
            1.0
        };
        Self { monitor, scale }
    }

    /// Mapping for a known DPI scale factor (1.0 = 96 DPI, 1.5 = 144 DPI).
    pub fn with_scale(monitor: PxRect, scale: f32) -> Self {
        Self {
            monitor,
            scale: if scale > 0.0 { scale } else { 1.0 },
        }
    }

    /// The virtual-desktop pixel under a point in window-local logical points.
    pub fn to_virtual(&self, x: f32, y: f32) -> PxPoint {
        #[allow(clippy::cast_possible_truncation)] // floor of a screen coordinate fits in i32
        let (px, py) = (
            (x * self.scale).floor() as i32,
            (y * self.scale).floor() as i32,
        );
        PxPoint::new(
            self.monitor.x.saturating_add(px),
            self.monitor.y.saturating_add(py),
        )
    }

    /// The window-local logical point of a virtual-desktop pixel's top-left corner.
    #[allow(clippy::cast_precision_loss)] // screen coordinates are far below 2^24
    pub fn to_points(&self, p: PxPoint) -> (f32, f32) {
        (
            (p.x - self.monitor.x) as f32 / self.scale,
            (p.y - self.monitor.y) as f32 / self.scale,
        )
    }

    /// A virtual-desktop rectangle in window-local logical points: `(left, top, right, bottom)`.
    pub fn rect_to_points(&self, r: &PxRect) -> (f32, f32, f32, f32) {
        let (l, t) = self.to_points(PxPoint::new(r.x, r.y));
        let (rt, b) = self.to_points(PxPoint::new(r.right(), r.bottom()));
        (l, t, rt, b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_corners_normalises() {
        let r = PxRect::from_corners(PxPoint::new(10, 20), PxPoint::new(-5, 5));
        assert_eq!(r, PxRect::new(-5, 5, 15, 15));
        assert_eq!(r.right(), 10);
        assert_eq!(r.bottom(), 20);
    }

    #[test]
    fn contains_is_right_bottom_exclusive() {
        let r = PxRect::new(0, 0, 10, 10);
        assert!(r.contains(PxPoint::new(0, 0)));
        assert!(r.contains(PxPoint::new(9, 9)));
        assert!(!r.contains(PxPoint::new(10, 9)));
        assert!(!r.contains(PxPoint::new(-1, 0)));
    }

    #[test]
    fn intersect_and_union() {
        let a = PxRect::new(0, 0, 100, 100);
        let b = PxRect::new(50, 80, 100, 100);
        assert_eq!(a.intersect(&b), Some(PxRect::new(50, 80, 50, 20)));
        assert_eq!(a.union(&b), PxRect::new(0, 0, 150, 180));
        assert_eq!(a.intersect(&PxRect::new(100, 0, 5, 5)), None);
    }

    #[test]
    fn shift_inside_keeps_size_and_shrinks_when_too_big() {
        let desk = PxRect::new(-1920, 0, 3840, 1080);
        let r = PxRect::new(1900, 1000, 100, 100);
        assert_eq!(r.shift_inside(&desk), PxRect::new(1820, 980, 100, 100));
        let r = PxRect::new(-3000, -10, 100, 50);
        assert_eq!(r.shift_inside(&desk), PxRect::new(-1920, 0, 100, 50));
        let huge = PxRect::new(-5000, -5000, 10_000, 10_000);
        assert_eq!(huge.shift_inside(&desk), desk);
    }

    #[test]
    fn approx_eq_allows_rounding() {
        let a = PxRect::new(-2560, 0, 2560, 1440);
        assert!(a.approx_eq(&PxRect::new(-2559, 1, 2559, 1440), 1));
        assert!(!a.approx_eq(&PxRect::new(0, 0, 2560, 1440), 1));
        assert!(!a.approx_eq(&PxRect::new(-2560, 0, 2563, 1440), 1));
    }

    #[test]
    fn clamp_to_desktop() {
        let desk = PxRect::new(0, 0, 1920, 1080);
        let r = PxRect::new(-10, -10, 100, 100);
        assert_eq!(r.clamp_to(&desk), PxRect::new(0, 0, 90, 90));
        let outside = PxRect::new(5000, 50, 10, 10);
        assert_eq!(outside.clamp_to(&desk), PxRect::new(1919, 50, 0, 0));
    }

    #[test]
    fn clamp_point_to_pixels() {
        let desk = PxRect::new(-100, 0, 200, 100);
        assert_eq!(
            clamp_point(PxPoint::new(500, -5), &desk),
            PxPoint::new(99, 0)
        );
        assert_eq!(
            clamp_point(PxPoint::new(-500, 50), &desk),
            PxPoint::new(-100, 50)
        );
    }

    #[test]
    fn mapping_at_150_percent() {
        // A 2560x1440 monitor at 150% is 1706.67 points wide, positioned left of the primary.
        let mon = PxRect::new(-2560, 0, 2560, 1440);
        let m = MonitorMapping::new(mon, 2560.0 / 1.5);
        assert!((m.scale - 1.5).abs() < 1e-4);
        assert_eq!(m.to_virtual(0.0, 0.0), PxPoint::new(-2560, 0));
        assert_eq!(m.to_virtual(100.0, 10.0), PxPoint::new(-2410, 15));
        let (x, y) = m.to_points(PxPoint::new(-2410, 15));
        assert!((x - 100.0).abs() < 1e-3 && (y - 10.0).abs() < 1e-3);
    }

    #[test]
    fn mapping_round_trips_every_pixel_corner() {
        for scale in [1.0_f32, 1.25, 1.5, 1.75, 2.0, 3.0] {
            let m = MonitorMapping::with_scale(PxRect::new(1920, -200, 3840, 2160), scale);
            for x in [1920, 1921, 2000, 2777, 5759] {
                let p = PxPoint::new(x, x - 2000);
                let (px, py) = m.to_points(p);
                // Sample the middle of the pixel to stay clear of float rounding at edges.
                let back = m.to_virtual(px + 0.5 / scale, py + 0.5 / scale);
                assert_eq!(back, p, "scale {scale}");
            }
        }
    }

    #[test]
    fn mapping_rect_to_points() {
        let m = MonitorMapping::with_scale(PxRect::new(100, 100, 400, 400), 2.0);
        let points = m.rect_to_points(&PxRect::new(120, 140, 40, 20));
        assert_eq!(points, (10.0, 20.0, 30.0, 30.0));
    }

    #[test]
    fn zero_width_mapping_falls_back_to_unit_scale() {
        let m = MonitorMapping::new(PxRect::new(0, 0, 100, 100), 0.0);
        assert!((m.scale - 1.0).abs() < f32::EPSILON);
    }
}
