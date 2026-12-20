//! Turning a frozen snapshot and a chosen rectangle into the final image.

use sc_capture::{PxRect, RgbaImage, Snapshot, cursor};
use sc_core::Metadata;

/// Where and when the pixels of `rect` were captured: the snapshot's time, the window under
/// the middle of the region (its app and title) and the monitor there.
pub fn metadata(snapshot: &Snapshot, rect: &PxRect) -> Metadata {
    let center = rect.center();
    let window = snapshot.window_at(center);
    let monitor = &snapshot.nearest_monitor(center).monitor;
    let captured_at = jiff::Timestamp::try_from(snapshot.taken_at())
        .unwrap_or_else(|_| jiff::Timestamp::now())
        .to_string();
    Metadata {
        captured_at,
        app_name: window.map_or_else(String::new, |w| w.app_name.clone()),
        window_title: window.map_or_else(String::new, |w| w.title.clone()),
        url: None,
        monitor: monitor.name.clone(),
        scale_factor: if monitor.scale_factor.is_finite() && monitor.scale_factor > 0.0 {
            monitor.scale_factor
        } else {
            1.0
        },
        tags: Vec::new(),
        favorite: false,
    }
}

/// The pixels of `rect`, with the cursor drawn on top when `include_cursor` is set and the cursor
/// was inside. `None` when the rectangle misses every monitor.
pub fn render(snapshot: &Snapshot, rect: &PxRect, include_cursor: bool) -> Option<RgbaImage> {
    let rect = snapshot.clamp(rect);
    let mut img = snapshot.crop(&rect)?;
    if include_cursor && let Some(at) = snapshot.cursor() {
        let scale = snapshot.nearest_monitor(at).monitor.scale_factor;
        cursor::composite(&mut img, &rect, &cursor::arrow(scale), at);
    }
    Some(img)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_capture::{CaptureBackend, FakeBackend, PxPoint};

    use crate::overlay::state::{Key, Outcome, OverlayState};

    fn snapshot() -> Snapshot {
        FakeBackend::new()
            .with_monitor(PxRect::new(0, 0, 40, 30), 1.0, [10, 10, 10, 255])
            .with_monitor(PxRect::new(40, 0, 40, 30), 2.0, [200, 200, 200, 255])
            .with_cursor(PxPoint::new(35, 5))
            .snapshot()
            .unwrap()
    }

    #[test]
    fn end_to_end_drag_across_monitors_produces_the_expected_pixels() {
        let snap = snapshot();
        let mut overlay = OverlayState::from_snapshot(&snap);
        overlay.pointer_pressed(PxPoint::new(30, 10), 4);
        overlay.pointer_moved(PxPoint::new(49, 19));
        overlay.pointer_released(PxPoint::new(49, 19));
        overlay.key(Key::Enter, false);
        let Some(Outcome::Accept(rect)) = overlay.outcome() else {
            panic!("expected an accepted region, got {:?}", overlay.outcome());
        };
        assert_eq!(rect, PxRect::new(30, 10, 20, 10));
        let img = render(&snap, &rect, false).unwrap();
        assert_eq!(img.dimensions(), (20, 10));
        for (x, _, p) in img.enumerate_pixels() {
            let want = if x < 10 { 10 } else { 200 };
            assert_eq!(p.0, [want, want, want, 255], "column {x}");
        }
    }

    #[test]
    fn cursor_is_drawn_only_when_asked_and_inside() {
        let snap = snapshot();
        let rect = PxRect::new(30, 0, 10, 10);
        let plain = render(&snap, &rect, false).unwrap();
        let with = render(&snap, &rect, true).unwrap();
        assert_eq!(plain.get_pixel(5, 5).0, [10, 10, 10, 255]);
        assert_eq!(
            with.get_pixel(5, 5).0,
            [0, 0, 0, 255],
            "arrow tip at cursor"
        );
        let elsewhere = PxRect::new(0, 20, 10, 10);
        assert_eq!(
            render(&snap, &elsewhere, true).unwrap(),
            render(&snap, &elsewhere, false).unwrap()
        );
    }

    #[test]
    fn metadata_names_the_window_and_monitor_under_the_region() {
        let snap = FakeBackend::new()
            .with_monitor(PxRect::new(0, 0, 40, 30), 1.0, [10, 10, 10, 255])
            .with_monitor(PxRect::new(40, 0, 40, 30), 2.0, [200, 200, 200, 255])
            .with_window(1, "Notes", PxRect::new(40, 0, 40, 30), 0)
            .snapshot()
            .unwrap();
        let m = metadata(&snap, &PxRect::new(42, 2, 10, 10));
        assert_eq!(
            (m.app_name.as_str(), m.window_title.as_str()),
            ("fake", "Notes")
        );
        assert_ne!(m.monitor, "");
        assert!(
            (m.scale_factor - 2.0).abs() < f32::EPSILON,
            "second monitor"
        );
        let m = metadata(&snap, &PxRect::new(2, 2, 10, 10));
        assert_eq!(m.window_title, "", "no window there");
        assert!(
            m.captured_at.parse::<jiff::Timestamp>().is_ok(),
            "{}",
            m.captured_at
        );
        assert!(m.tags.is_empty() && !m.favorite);
    }

    #[test]
    fn off_desktop_rect_renders_nothing() {
        assert!(render(&snapshot(), &PxRect::new(500, 500, 5, 5), false).is_none());
    }
}
