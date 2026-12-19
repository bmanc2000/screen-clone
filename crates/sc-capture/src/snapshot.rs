//! A frozen desktop and the lookups the overlay needs on it.

use std::time::SystemTime;

use image::RgbaImage;

use crate::geometry::{PxPoint, PxRect, clamp_point};
use crate::{MonitorFrame, WindowInfo};

/// Every monitor's pixels, the visible windows and the cursor at one moment.
#[derive(Debug, Clone)]
pub struct Snapshot {
    frames: Vec<MonitorFrame>,
    /// Sorted front-most first.
    windows: Vec<WindowInfo>,
    cursor: Option<PxPoint>,
    taken_at: SystemTime,
    desktop: PxRect,
}

impl Snapshot {
    /// Builds a snapshot. `frames` must not be empty.
    pub fn new(
        frames: Vec<MonitorFrame>,
        mut windows: Vec<WindowInfo>,
        cursor: Option<PxPoint>,
        taken_at: SystemTime,
    ) -> Self {
        windows.sort_by_key(|w| std::cmp::Reverse(w.z));
        let desktop = frames
            .iter()
            .map(|f| f.monitor.rect)
            .reduce(|a, b| a.union(&b))
            .unwrap_or_default();
        Self {
            frames,
            windows,
            cursor,
            taken_at,
            desktop,
        }
    }

    pub fn frames(&self) -> &[MonitorFrame] {
        &self.frames
    }

    /// Visible windows, front-most first.
    pub fn windows(&self) -> &[WindowInfo] {
        &self.windows
    }

    pub fn cursor(&self) -> Option<PxPoint> {
        self.cursor
    }

    pub fn taken_at(&self) -> SystemTime {
        self.taken_at
    }

    /// The bounding box of every monitor. Parts of it may be outside all monitors when monitors
    /// have different sizes; those pixels crop as transparent.
    pub fn desktop(&self) -> PxRect {
        self.desktop
    }

    /// The monitor whose pixels contain `p`.
    pub fn monitor_at(&self, p: PxPoint) -> Option<&MonitorFrame> {
        self.frames.iter().find(|f| f.monitor.rect.contains(p))
    }

    /// The monitor containing `p`, or the closest one when `p` is in a gap or off the desktop.
    ///
    /// # Panics
    ///
    /// Never: [`Snapshot::new`] is only reached with at least one monitor.
    pub fn nearest_monitor(&self, p: PxPoint) -> &MonitorFrame {
        self.monitor_at(p).unwrap_or_else(|| {
            self.frames
                .iter()
                .min_by_key(|f| {
                    let c = clamp_point(p, &f.monitor.rect);
                    u64::from(c.x.abs_diff(p.x)).pow(2) + u64::from(c.y.abs_diff(p.y)).pow(2)
                })
                .expect("a snapshot always has at least one monitor")
        })
    }

    /// The primary monitor, or the first one when none is marked primary.
    ///
    /// # Panics
    ///
    /// Never: a snapshot always has at least one monitor.
    pub fn primary_monitor(&self) -> &MonitorFrame {
        self.frames
            .iter()
            .find(|f| f.monitor.is_primary)
            .unwrap_or(&self.frames[0])
    }

    /// The front-most window containing `p`.
    pub fn window_at(&self, p: PxPoint) -> Option<&WindowInfo> {
        self.windows.iter().find(|w| w.rect.contains(p))
    }

    /// The window that had keyboard focus when the snapshot was taken.
    pub fn focused_window(&self) -> Option<&WindowInfo> {
        self.windows.iter().find(|w| w.is_focused)
    }

    /// `r` limited to the desktop bounds.
    pub fn clamp(&self, r: &PxRect) -> PxRect {
        r.clamp_to(&self.desktop)
    }

    /// The RGBA colour of the pixel at `p`, if a monitor covers it.
    pub fn pixel_at(&self, p: PxPoint) -> Option<[u8; 4]> {
        let f = self.monitor_at(p)?;
        let x = p.x.abs_diff(f.monitor.rect.x);
        let y = p.y.abs_diff(f.monitor.rect.y);
        Some(f.image.get_pixel(x, y).0)
    }

    /// Cuts `r` out of the frozen monitors. A region spanning monitors is stitched together; pixels
    /// that no monitor covers are transparent. Returns `None` when `r` does not touch the desktop.
    pub fn crop(&self, r: &PxRect) -> Option<RgbaImage> {
        let r = self.clamp(r);
        if r.is_empty() {
            return None;
        }
        let mut out = RgbaImage::new(r.width, r.height);
        for f in &self.frames {
            let Some(part) = r.intersect(&f.monitor.rect) else {
                continue;
            };
            let src_x = part.x.abs_diff(f.monitor.rect.x);
            let src_y = part.y.abs_diff(f.monitor.rect.y);
            let dst_x = part.x.abs_diff(r.x);
            let dst_y = part.y.abs_diff(r.y);
            let row_bytes = part.width as usize * 4;
            for row in 0..part.height {
                let src = pixel_offset(&f.image, src_x, src_y + row);
                let dst = pixel_offset(&out, dst_x, dst_y + row);
                out.as_mut()[dst..dst + row_bytes]
                    .copy_from_slice(&f.image.as_raw()[src..src + row_bytes]);
            }
        }
        Some(out)
    }
}

fn pixel_offset(img: &RgbaImage, x: u32, y: u32) -> usize {
    (y as usize * img.width() as usize + x as usize) * 4
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeBackend;
    use crate::{CaptureBackend, MonitorInfo};

    /// Primary 4x3 at the origin, a 2x2 monitor to its left at (-2, 1).
    fn two_monitors() -> Snapshot {
        FakeBackend::new()
            .with_monitor(PxRect::new(0, 0, 4, 3), 1.0, [200, 0, 0, 255])
            .with_monitor(PxRect::new(-2, 1, 2, 2), 1.5, [0, 0, 200, 255])
            .with_window(1, "Editor", PxRect::new(0, 0, 3, 3), 1)
            .with_window(2, "Dialog", PxRect::new(1, 1, 2, 1), 5)
            .with_cursor(PxPoint::new(2, 1))
            .snapshot()
            .unwrap()
    }

    #[test]
    fn desktop_is_the_union_of_monitors() {
        assert_eq!(two_monitors().desktop(), PxRect::new(-2, 0, 6, 3));
    }

    #[test]
    fn monitor_lookup() {
        let s = two_monitors();
        assert_eq!(s.monitor_at(PxPoint::new(-1, 2)).unwrap().monitor.id, 1);
        assert_eq!(s.monitor_at(PxPoint::new(3, 0)).unwrap().monitor.id, 0);
        // (-2, 0) is in the gap above the small monitor.
        assert!(s.monitor_at(PxPoint::new(-2, 0)).is_none());
        assert_eq!(s.nearest_monitor(PxPoint::new(-2, 0)).monitor.id, 1);
        assert_eq!(s.nearest_monitor(PxPoint::new(50, 1)).monitor.id, 0);
        assert!(s.primary_monitor().monitor.is_primary);
    }

    #[test]
    fn window_under_cursor_uses_z_order() {
        let s = two_monitors();
        assert_eq!(s.window_at(PxPoint::new(1, 1)).unwrap().title, "Dialog");
        assert_eq!(s.window_at(PxPoint::new(0, 2)).unwrap().title, "Editor");
        assert!(s.window_at(PxPoint::new(3, 0)).is_none());
        assert_eq!(s.windows()[0].z, 5, "front-most first");
    }

    #[test]
    fn crop_within_one_monitor() {
        let s = two_monitors();
        let img = s.crop(&PxRect::new(1, 1, 2, 2)).unwrap();
        assert_eq!(img.dimensions(), (2, 2));
        assert!(img.pixels().all(|p| p.0 == [200, 0, 0, 255]));
    }

    #[test]
    fn crop_spanning_two_monitors_fills_gaps_with_transparency() {
        let s = two_monitors();
        let img = s.crop(&PxRect::new(-2, 0, 4, 3)).unwrap();
        assert_eq!(img.dimensions(), (4, 3));
        // Row 0, columns 0-1 are in the gap above the left monitor.
        assert_eq!(img.get_pixel(0, 0).0, [0, 0, 0, 0]);
        assert_eq!(img.get_pixel(1, 0).0, [0, 0, 0, 0]);
        assert_eq!(img.get_pixel(0, 1).0, [0, 0, 200, 255]);
        assert_eq!(img.get_pixel(1, 2).0, [0, 0, 200, 255]);
        assert_eq!(img.get_pixel(2, 0).0, [200, 0, 0, 255]);
        assert_eq!(img.get_pixel(3, 2).0, [200, 0, 0, 255]);
    }

    #[test]
    fn crop_is_clamped_and_rejects_off_desktop_regions() {
        let s = two_monitors();
        let img = s.crop(&PxRect::new(2, -5, 100, 100)).unwrap();
        assert_eq!(img.dimensions(), (2, 3));
        assert!(s.crop(&PxRect::new(100, 100, 5, 5)).is_none());
        assert!(s.crop(&PxRect::new(0, 0, 0, 5)).is_none());
    }

    #[test]
    fn crop_preserves_individual_pixels() {
        let mut img = RgbaImage::new(3, 2);
        for (x, y, p) in img.enumerate_pixels_mut() {
            #[allow(clippy::cast_possible_truncation)]
            let v = (y * 3 + x) as u8;
            *p = image::Rgba([v, v, v, 255]);
        }
        let s = FakeBackend::new()
            .with_monitor_image(PxRect::new(10, 20, 3, 2), 1.0, img)
            .snapshot()
            .unwrap();
        let out = s.crop(&PxRect::new(11, 20, 2, 2)).unwrap();
        let values: Vec<u8> = out.pixels().map(|p| p.0[0]).collect();
        assert_eq!(values, vec![1, 2, 4, 5]);
        assert_eq!(s.pixel_at(PxPoint::new(12, 21)), Some([5, 5, 5, 255]));
        assert_eq!(s.pixel_at(PxPoint::new(13, 21)), None);
    }

    #[test]
    fn focused_window_lookup() {
        let s = FakeBackend::new()
            .with_monitor(PxRect::new(0, 0, 10, 10), 1.0, [0; 4])
            .with_window(7, "A", PxRect::new(0, 0, 5, 5), 1)
            .with_focused_window(8, "B", PxRect::new(5, 5, 5, 5), 2)
            .snapshot()
            .unwrap();
        assert_eq!(s.focused_window().unwrap().id, 8);
        let MonitorInfo { scale_factor, .. } = &s.frames()[0].monitor;
        assert!((scale_factor - 1.0).abs() < f32::EPSILON);
    }
}
