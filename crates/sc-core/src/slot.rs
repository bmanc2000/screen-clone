//! Style slots: which remembered style (and preset list) an object kind uses, and each slot's
//! default style. The defaults are tuned to read on light and dark screenshots alike (spec:
//! red #E5484D arrows with a white outline, yellow #FFD23F highlight at 40 %, white callouts
//! with dark text).

use serde::{Deserialize, Serialize};

use crate::object::ObjectKind;
use crate::style::{Color, LineCap, Style};

/// Dark text for callouts on their white bubble.
pub const CALLOUT_TEXT: Color = Color::rgb(0x11, 0x11, 0x11);

/// A family of objects sharing one remembered style and one list of presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StyleSlot {
    Arrow,
    Shape,
    Text,
    Callout,
    Step,
    Highlight,
    Blur,
    Spotlight,
    Magnify,
    Pen,
}

impl StyleSlot {
    pub const ALL: [StyleSlot; 10] = [
        Self::Arrow,
        Self::Shape,
        Self::Text,
        Self::Callout,
        Self::Step,
        Self::Highlight,
        Self::Blur,
        Self::Spotlight,
        Self::Magnify,
        Self::Pen,
    ];

    /// The slot an object of `kind` takes its style from; `None` for images.
    pub fn of_kind(kind: &ObjectKind) -> Option<Self> {
        Some(match kind {
            ObjectKind::Arrow { .. } | ObjectKind::Line { .. } => Self::Arrow,
            ObjectKind::Shape { .. } => Self::Shape,
            ObjectKind::Text { .. } => Self::Text,
            ObjectKind::Callout { .. } => Self::Callout,
            ObjectKind::Step { .. } => Self::Step,
            ObjectKind::Highlight { .. } => Self::Highlight,
            ObjectKind::Blur { .. } => Self::Blur,
            ObjectKind::Spotlight { .. } => Self::Spotlight,
            ObjectKind::Magnify { .. } => Self::Magnify,
            ObjectKind::Pen { .. } => Self::Pen,
            ObjectKind::Image { .. } => return None,
        })
    }

    /// The style new objects of this slot start with.
    pub fn default_style(self) -> Style {
        let plain = Style {
            outline: None,
            end_cap: LineCap::None,
            ..Style::default()
        };
        match self {
            Self::Arrow => Style::default(),
            // Redaction and spotlight ignore colour.
            Self::Shape | Self::Blur | Self::Spotlight => plain,
            Self::Text => Style {
                font_size: 24.0,
                bold: true,
                ..plain
            },
            Self::Callout => Style {
                stroke: CALLOUT_TEXT,
                fill: Color::WHITE,
                stroke_width: 2.0,
                outline: Some(Color::rgb(0xC8, 0xCC, 0xD4)),
                shadow: true,
                font_size: 18.0,
                ..plain
            },
            Self::Step => Style {
                font_size: 18.0,
                bold: true,
                outline: Some(Color::WHITE),
                ..plain
            },
            Self::Highlight => Style {
                stroke: Color::HIGHLIGHT_YELLOW,
                opacity: 0.4,
                ..plain
            },
            // The stroke is the lens rim.
            Self::Magnify => Style {
                stroke: Color::WHITE,
                stroke_width: 3.0,
                shadow: true,
                ..plain
            },
            Self::Pen => Style {
                stroke_width: 4.0,
                ..plain
            },
        }
    }

    /// Lower-case name, as used in `presets.json`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Arrow => "arrow",
            Self::Shape => "shape",
            Self::Text => "text",
            Self::Callout => "callout",
            Self::Step => "step",
            Self::Highlight => "highlight",
            Self::Blur => "blur",
            Self::Spotlight => "spotlight",
            Self::Magnify => "magnify",
            Self::Pen => "pen",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_default_is_valid_and_names_match_serde() {
        for s in StyleSlot::ALL {
            let st = s.default_style();
            assert!((0.0..=1.0).contains(&st.opacity) && st.font_size > 0.0);
            assert_eq!(serde_json::to_value(s).unwrap(), s.name());
        }
        assert!((StyleSlot::Highlight.default_style().opacity - 0.4).abs() < 1e-6);
        assert_eq!(StyleSlot::Callout.default_style().fill, Color::WHITE);
    }
}
