//! Canvas zoom and pan: the mapping between document pixels and screen points.

use eframe::egui::{Pos2, Rect, Vec2, pos2, vec2};

pub const MIN_ZOOM: f32 = 0.05;
pub const MAX_ZOOM: f32 = 16.0;
/// Margin kept around the image when fitting, in points.
const FIT_MARGIN: f32 = 32.0;

/// How the shown part of the document sits in the canvas area.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    /// Screen points per document pixel.
    pub zoom: f32,
    /// Offset of the image centre from the canvas centre, in points.
    pub pan: Vec2,
    /// Refit whenever the canvas or image size changes, until the user zooms or pans.
    pub fit: bool,
}

impl Default for View {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            pan: Vec2::ZERO,
            fit: true,
        }
    }
}

/// A view resolved against this frame's canvas area and shown document rectangle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mapping {
    /// The shown document area, in document pixels.
    pub shown: Rect,
    pub canvas: Rect,
    pub zoom: f32,
    pub pan: Vec2,
}

impl Mapping {
    pub fn to_screen(self, p: Pos2) -> Pos2 {
        self.canvas.center() + self.pan + (p - self.shown.center()) * self.zoom
    }

    pub fn to_doc(self, s: Pos2) -> Pos2 {
        self.shown.center() + (s - self.canvas.center() - self.pan) / self.zoom
    }

    pub fn rect_to_screen(&self, r: Rect) -> Rect {
        Rect::from_min_max(self.to_screen(r.min), self.to_screen(r.max))
    }

    /// The size of one screen point in document pixels.
    pub fn px(&self) -> f32 {
        1.0 / self.zoom
    }
}

impl View {
    /// The zoom that fits `shown` inside `canvas`, never above 100 %.
    pub fn fit_zoom(canvas: Rect, shown: Rect) -> f32 {
        let avail = (canvas.size() - vec2(FIT_MARGIN, FIT_MARGIN) * 2.0).max(vec2(1.0, 1.0));
        let z = (avail.x / shown.width().max(1.0)).min(avail.y / shown.height().max(1.0));
        z.clamp(MIN_ZOOM, 1.0)
    }

    pub fn mapping(&mut self, canvas: Rect, shown: Rect) -> Mapping {
        if self.fit {
            self.zoom = Self::fit_zoom(canvas, shown);
            self.pan = Vec2::ZERO;
        }
        Mapping {
            shown,
            canvas,
            zoom: self.zoom,
            pan: self.pan,
        }
    }

    /// Zooms by `factor`, keeping the document point under `anchor` (a screen point) still.
    pub fn zoom_at(&mut self, m: &Mapping, factor: f32, anchor: Pos2) {
        let doc = m.to_doc(anchor);
        self.zoom = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        self.fit = false;
        // Solve to_screen(doc) == anchor for pan.
        self.pan = anchor - m.canvas.center() - (doc - m.shown.center()) * self.zoom;
    }

    /// Sets an absolute zoom around the canvas centre.
    pub fn set_zoom(&mut self, m: &Mapping, zoom: f32) {
        self.zoom_at(m, zoom / self.zoom, m.canvas.center());
    }

    pub fn pan_by(&mut self, delta: Vec2) {
        self.pan += delta;
        self.fit = false;
    }

    pub fn fit(&mut self) {
        self.fit = true;
    }
}

/// `egui` position of a document point.
pub fn pos(p: sc_core::Point) -> Pos2 {
    pos2(p.x, p.y)
}

/// Document point of an `egui` position.
pub fn point(p: Pos2) -> sc_core::Point {
    sc_core::Point::new(p.x, p.y)
}

pub fn rect(r: sc_core::Rect) -> Rect {
    Rect::from_min_size(pos2(r.x, r.y), vec2(r.width, r.height))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canvas() -> Rect {
        Rect::from_min_size(pos2(100.0, 50.0), vec2(800.0, 600.0))
    }

    #[test]
    fn fit_never_upscales_and_fits_big_images() {
        let small = Rect::from_min_size(Pos2::ZERO, vec2(100.0, 100.0));
        assert!((View::fit_zoom(canvas(), small) - 1.0).abs() < f32::EPSILON);
        let big = Rect::from_min_size(Pos2::ZERO, vec2(3000.0, 1000.0));
        let z = View::fit_zoom(canvas(), big);
        assert!(z < 1.0 && 3000.0 * z <= 800.0);
    }

    #[test]
    fn mapping_round_trips() {
        let mut v = View::default();
        let m = v.mapping(
            canvas(),
            Rect::from_min_size(pos2(10.0, 20.0), vec2(200.0, 100.0)),
        );
        let p = pos2(37.0, 61.0);
        let back = m.to_doc(m.to_screen(p));
        assert!((back - p).length() < 1e-3);
        // The shown area is centred in the canvas.
        assert!((m.to_screen(pos2(110.0, 70.0)) - canvas().center()).length() < 1e-3);
    }

    #[test]
    fn zoom_keeps_the_anchor_still_and_leaves_fit_mode() {
        let mut v = View::default();
        let shown = Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0));
        let m = v.mapping(canvas(), shown);
        let anchor = pos2(300.0, 200.0);
        let doc = m.to_doc(anchor);
        v.zoom_at(&m, 2.0, anchor);
        assert!(!v.fit);
        let m2 = v.mapping(canvas(), shown);
        assert!((m2.to_screen(doc) - anchor).length() < 1e-3);
        assert!((m2.zoom - 2.0).abs() < 1e-6);
        v.fit();
        assert!((v.mapping(canvas(), shown).zoom - 1.0).abs() < 1e-6);
    }
}
