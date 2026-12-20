//! Reusable styled pieces. Each takes the tokens it should draw with, so a surface that uses a
//! fixed scheme ([`super::scoped`]) passes that scheme's tokens.

use eframe::egui::{CornerRadius, Frame, Margin, Painter, Rect, RichText, Stroke, Ui};

use super::Tokens;

/// Frame for a floating toolbar or popover: a `surface` card with a hairline border.
pub fn floating_frame(t: &Tokens) -> Frame {
    Frame::NONE
        .fill(t.surface)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(10, 8))
        .stroke(Stroke::new(1.0, t.border))
}

/// A `surface` panel frame with the given inner margin.
pub fn panel_frame(t: &Tokens, margin: Margin) -> Frame {
    Frame::new().fill(t.surface).inner_margin(margin)
}

/// Paints the background of an info pill (a size label, the magnifier's readout), for text
/// that is then drawn in `t.text`.
pub fn paint_pill(painter: &Painter, rect: Rect, radius: impl Into<CornerRadius>, t: &Tokens) {
    painter.rect_filled(rect, radius, t.surface);
}

/// Secondary text.
pub fn muted(t: &Tokens, text: impl Into<String>) -> RichText {
    RichText::new(text).color(t.text_muted)
}

/// Small hint text, such as a key legend.
pub fn hint(t: &Tokens, text: impl Into<String>) -> RichText {
    muted(t, text).size(11.0)
}

/// A muted, small, bold group title with space above and below.
pub fn section_header(ui: &mut Ui, t: &Tokens, title: &str) {
    ui.add_space(14.0);
    ui.label(muted(t, title).small().strong());
    ui.add_space(4.0);
}
