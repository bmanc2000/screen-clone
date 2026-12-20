//! Icons for the M4 tools and the layers panel, drawn like those in `widgets` (16 × 16 grid).

use eframe::egui::{self, CornerRadius, Pos2, Rect, Shape, Stroke, StrokeKind, vec2};

use super::widgets::Icon;

/// Paints one of the icons `widgets::paint_icon` leaves to this module. `o` is the grid's
/// top-left and `s` its scale.
#[allow(clippy::too_many_lines)] // a few strokes per icon
pub fn paint(painter: &egui::Painter, o: Pos2, s: f32, st: Stroke, icon: Icon) {
    let p = |x: f32, y: f32| o + vec2(x, y) * s;
    let line = |pts: Vec<Pos2>| {
        painter.add(Shape::line(pts, st));
    };
    let color = st.color;
    match icon {
        Icon::Callout => {
            painter.rect_stroke(
                Rect::from_min_max(p(2.0, 2.5), p(14.0, 10.5)),
                CornerRadius::same(2),
                st,
                StrokeKind::Middle,
            );
            line(vec![p(5.0, 10.5), p(4.0, 14.0), p(8.0, 10.5)]);
        }
        Icon::Step => {
            painter.circle_stroke(p(8.0, 8.0), 6.0 * s, st);
            line(vec![p(7.0, 5.5), p(8.5, 4.5), p(8.5, 11.5)]);
        }
        Icon::Highlight => {
            painter.rect_filled(
                Rect::from_min_max(p(2.0, 6.0), p(14.0, 11.0)),
                CornerRadius::same(1),
                color.gamma_multiply(0.45),
            );
            line(vec![p(2.0, 12.5), p(14.0, 12.5)]);
        }
        Icon::Blur => {
            for y in [4.0, 8.0, 12.0] {
                for x in [4.0, 8.0, 12.0] {
                    let r = if (x + y) % 8.0 == 0.0 { 1.6 } else { 1.0 };
                    painter.circle_filled(p(x, y), r * s, color);
                }
            }
        }
        Icon::Spotlight => {
            painter.rect_filled(
                Rect::from_min_max(p(1.5, 2.5), p(14.5, 13.5)),
                CornerRadius::same(1),
                color.gamma_multiply(0.35),
            );
            painter.rect_stroke(
                Rect::from_min_max(p(5.0, 5.5), p(11.0, 10.5)),
                CornerRadius::ZERO,
                st,
                StrokeKind::Middle,
            );
        }
        Icon::Magnify => {
            painter.circle_stroke(p(7.0, 7.0), 4.5 * s, st);
            line(vec![p(10.5, 10.5), p(14.0, 14.0)]);
        }
        Icon::Pen => {
            line(vec![
                p(2.0, 11.0),
                p(4.5, 6.0),
                p(7.0, 10.0),
                p(9.5, 5.0),
                p(12.0, 9.0),
                p(14.0, 4.0),
            ]);
        }
        Icon::Picker => {
            line(vec![p(3.0, 13.0), p(9.5, 6.5)]);
            painter.circle_filled(p(11.0, 5.0), 2.5 * s, color);
            line(vec![p(2.5, 13.5), p(3.0, 13.0)]);
        }
        Icon::Lock | Icon::Unlock => {
            painter.rect_filled(
                Rect::from_min_max(p(3.5, 7.5), p(12.5, 14.0)),
                CornerRadius::same(1),
                color,
            );
            // The shackle: closed over the body, or swung up and open to the right.
            let lift = if icon == Icon::Lock { 0.0 } else { -2.0 };
            let x1 = if icon == Icon::Lock { 10.5 } else { 13.5 };
            let x0 = x1 - 5.0;
            line(vec![
                p(x0, 7.5),
                p(x0, 4.5 + lift),
                p(x0 + 1.0, 2.8 + lift),
                p(x1 - 1.0, 2.8 + lift),
                p(x1, 4.5 + lift),
                p(x1, if icon == Icon::Lock { 7.5 } else { 5.5 + lift }),
            ]);
        }
        Icon::Up => line(vec![p(4.0, 10.0), p(8.0, 6.0), p(12.0, 10.0)]),
        Icon::Down => line(vec![p(4.0, 6.0), p(8.0, 10.0), p(12.0, 6.0)]),
        Icon::Effects => {
            painter.rect_stroke(
                Rect::from_min_max(p(2.5, 2.5), p(11.5, 11.5)),
                CornerRadius::ZERO,
                st,
                StrokeKind::Middle,
            );
            line(vec![p(5.0, 14.0), p(14.0, 14.0), p(14.0, 5.0)]);
        }
        _ => {
            painter.circle_stroke(
                p(8.0, 8.0),
                5.0 * s,
                Stroke::new(st.width, color.gamma_multiply(0.5)),
            );
        }
    }
}
