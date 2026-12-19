//! Canvas zoom and pan: the mapping between document pixels and screen points.

use eframe::egui::{Pos2, Rect, Vec2, pos2, vec2};

pub const MIN_ZOOM: f32 = 0.05;
pub const MAX_ZOOM: f32 = 16.0;
/// Margin kept around the image when fitting, in points.
const FIT_MARGIN: f32 = 32.0;

/// How the shown part of the document sits in the canvas area.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    /// Physical screen pixels per document pixel: 1.0 is a true 100 %, whatever the Windows
    /// display scale.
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

/// A view resolved against this frame's canvas area, shown document rectangle and display
/// scale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mapping {
    /// The shown document area, in document pixels.
    pub shown: Rect,
    pub canvas: Rect,
    /// Screen points per document pixel (`View::zoom / ppp`).
    pub zoom: f32,
    /// Physical pixels per point.
    pub ppp: f32,
    /// Screen position of the shown area's top-left corner, on the physical pixel grid.
    origin: Pos2,
}

impl Mapping {
    fn new(shown: Rect, canvas: Rect, physical_zoom: f32, pan: Vec2, ppp: f32) -> Self {
        let zoom = physical_zoom / ppp;
        let origin = canvas.center() + pan - shown.size() * zoom / 2.0;
        // Snap to whole physical pixels so 100 % maps image pixels 1:1 onto screen pixels.
        let origin = pos2(
            (origin.x * ppp).round() / ppp,
            (origin.y * ppp).round() / ppp,
        );
        Self {
            shown,
            canvas,
            zoom,
            ppp,
            origin,
        }
    }

    pub fn to_screen(self, p: Pos2) -> Pos2 {
        self.origin + (p - self.shown.min) * self.zoom
    }

    pub fn to_doc(self, s: Pos2) -> Pos2 {
        self.shown.min + (s - self.origin) / self.zoom
    }

    pub fn rect_to_screen(&self, r: Rect) -> Rect {
        Rect::from_min_max(self.to_screen(r.min), self.to_screen(r.max))
    }

    /// The size of one screen point in document pixels.
    pub fn px(&self) -> f32 {
        1.0 / self.zoom
    }

    /// Physical screen pixels per document pixel.
    pub fn physical_zoom(&self) -> f32 {
        self.zoom * self.ppp
    }
}

impl View {
    /// The physical zoom that fits `shown` inside `canvas`, never above 100 % (1:1 pixels).
    pub fn fit_zoom(canvas: Rect, shown: Rect, ppp: f32) -> f32 {
        let avail = (canvas.size() - vec2(FIT_MARGIN, FIT_MARGIN) * 2.0).max(vec2(1.0, 1.0));
        let points = (avail.x / shown.width().max(1.0)).min(avail.y / shown.height().max(1.0));
        (points * ppp).clamp(MIN_ZOOM, 1.0)
    }

    /// Resolves the view for this frame. `ppp` is the display's physical pixels per point.
    pub fn mapping(&mut self, canvas: Rect, shown: Rect, ppp: f32) -> Mapping {
        if self.fit {
            self.zoom = Self::fit_zoom(canvas, shown, ppp);
            self.pan = Vec2::ZERO;
        }
        Mapping::new(shown, canvas, self.zoom, self.pan, ppp)
    }

    /// Zooms by `factor`, keeping the document point under `anchor` (a screen point) still.
    pub fn zoom_at(&mut self, m: &Mapping, factor: f32, anchor: Pos2) {
        let doc = m.to_doc(anchor);
        self.zoom = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        self.fit = false;
        // Solve to_screen(doc) == anchor for pan (before pixel snapping).
        let z = self.zoom / m.ppp;
        self.pan = anchor - m.canvas.center() - (doc - m.shown.center()) * z;
    }

    /// Sets an absolute physical zoom (1.0 = 100 %) around the canvas centre.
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
        assert!((View::fit_zoom(canvas(), small, 1.0) - 1.0).abs() < f32::EPSILON);
        let big = Rect::from_min_size(Pos2::ZERO, vec2(3000.0, 1000.0));
        let z = View::fit_zoom(canvas(), big, 1.0);
        assert!(z < 1.0 && 3000.0 * z <= 800.0);
    }

    #[test]
    fn mapping_round_trips_at_any_zoom_pan_and_scale() {
        let shown = Rect::from_min_size(pos2(10.0, 20.0), vec2(200.0, 100.0));
        for (zoom, pan, ppp) in [
            (1.0, Vec2::ZERO, 1.0),
            (2.5, vec2(13.0, -7.0), 1.0),
            (0.3, vec2(-40.0, 22.5), 1.5),
            (1.0, vec2(3.3, 1.1), 1.25),
        ] {
            let mut v = View {
                zoom,
                pan,
                fit: false,
            };
            let m = v.mapping(canvas(), shown, ppp);
            let p = pos2(37.0, 61.0);
            let back = m.to_doc(m.to_screen(p));
            assert!((back - p).length() < 1e-3, "{zoom} {pan:?} {ppp}");
            assert!((m.physical_zoom() - zoom).abs() < 1e-6);
            // Pan moves the image by (almost exactly) the pan, give or take pixel snapping.
            let centre = m.to_screen(shown.center());
            assert!((centre - (canvas().center() + pan)).length() <= 1.0 / ppp);
        }
    }

    #[test]
    fn hundred_percent_at_150_percent_scaling_is_one_to_one_on_whole_pixels() {
        let shown = Rect::from_min_size(Pos2::ZERO, vec2(301.0, 157.0));
        let mut v = View {
            zoom: 1.0,
            pan: vec2(0.37, 0.0),
            fit: false,
        };
        let m = v.mapping(canvas(), shown, 1.5);
        let (a, b) = (m.to_screen(pos2(0.0, 0.0)), m.to_screen(pos2(1.0, 0.0)));
        assert!(
            ((b.x - a.x) * 1.5 - 1.0).abs() < 1e-3,
            "one image pixel = one physical pixel"
        );
        let phys = a.x * 1.5;
        assert!(
            (phys - phys.round()).abs() < 1e-4,
            "image starts on a physical pixel edge"
        );
        // Fit can reach a true 100 % when the image is small enough.
        let small = Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0));
        assert!((View::fit_zoom(canvas(), small, 1.5) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn zoom_keeps_the_anchor_still_and_leaves_fit_mode() {
        let mut v = View::default();
        let shown = Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0));
        let m = v.mapping(canvas(), shown, 1.0);
        let anchor = pos2(300.0, 200.0);
        let doc = m.to_doc(anchor);
        v.zoom_at(&m, 2.0, anchor);
        assert!(!v.fit);
        let m2 = v.mapping(canvas(), shown, 1.0);
        assert!((m2.to_screen(doc) - anchor).length() < 1.0);
        assert!((m2.zoom - 2.0).abs() < 1e-6);
        v.fit();
        assert!((v.mapping(canvas(), shown, 1.0).zoom - 1.0).abs() < 1e-6);
    }
}
