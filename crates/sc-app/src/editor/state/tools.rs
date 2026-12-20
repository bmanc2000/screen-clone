//! The tools on the left rail, the style each one remembers, and per-tool options.

use std::collections::BTreeMap;

use sc_core::{Color, ShapeKind, StepSequence, Style, StyleSlot};

/// Editing tools on the left rail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tool {
    #[default]
    Select,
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
    Crop,
    /// Colour picker: a click takes the pixel's colour into the current style, then the
    /// previous tool comes back.
    Picker,
}

impl Tool {
    pub const ALL: [Tool; 13] = [
        Tool::Select,
        Tool::Arrow,
        Tool::Shape,
        Tool::Text,
        Tool::Callout,
        Tool::Step,
        Tool::Highlight,
        Tool::Blur,
        Tool::Spotlight,
        Tool::Magnify,
        Tool::Pen,
        Tool::Crop,
        Tool::Picker,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Tool::Select => "Select",
            Tool::Arrow => "Arrow",
            Tool::Shape => "Shape",
            Tool::Text => "Text",
            Tool::Callout => "Callout",
            Tool::Step => "Step",
            Tool::Highlight => "Highlight",
            Tool::Blur => "Blur",
            Tool::Spotlight => "Spotlight",
            Tool::Magnify => "Magnify",
            Tool::Pen => "Pen",
            Tool::Crop => "Crop",
            Tool::Picker => "Colour picker",
        }
    }

    /// The single-letter shortcut, as in the spec.
    pub fn shortcut(self) -> char {
        match self {
            Tool::Select => 'V',
            Tool::Arrow => 'A',
            Tool::Shape => 'R',
            Tool::Text => 'T',
            Tool::Callout => 'C',
            Tool::Step => 'N',
            Tool::Highlight => 'H',
            Tool::Blur => 'B',
            Tool::Spotlight => 'S',
            Tool::Magnify => 'M',
            Tool::Pen => 'P',
            Tool::Crop => 'X',
            Tool::Picker => 'I',
        }
    }

    /// The style slot this tool draws with.
    pub fn slot(self) -> Option<StyleSlot> {
        Some(match self {
            Tool::Arrow => StyleSlot::Arrow,
            Tool::Shape => StyleSlot::Shape,
            Tool::Text => StyleSlot::Text,
            Tool::Callout => StyleSlot::Callout,
            Tool::Step => StyleSlot::Step,
            Tool::Highlight => StyleSlot::Highlight,
            Tool::Blur => StyleSlot::Blur,
            Tool::Spotlight => StyleSlot::Spotlight,
            Tool::Magnify => StyleSlot::Magnify,
            Tool::Pen => StyleSlot::Pen,
            Tool::Select | Tool::Crop | Tool::Picker => return None,
        })
    }

    /// True for tools that draw by dragging out a box or line.
    pub fn draws_by_drag(self) -> bool {
        matches!(
            self,
            Tool::Arrow
                | Tool::Shape
                | Tool::Callout
                | Tool::Highlight
                | Tool::Blur
                | Tool::Spotlight
                | Tool::Magnify
        )
    }
}

/// The last style used per slot, so new objects look like the previous one.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolStyles(BTreeMap<StyleSlot, Style>);

impl Default for ToolStyles {
    fn default() -> Self {
        Self(
            StyleSlot::ALL
                .iter()
                .map(|s| (*s, s.default_style()))
                .collect(),
        )
    }
}

impl ToolStyles {
    pub fn get(&self, slot: StyleSlot) -> &Style {
        self.0.get(&slot).expect("every slot has a style")
    }

    pub fn get_mut(&mut self, slot: StyleSlot) -> &mut Style {
        self.0.get_mut(&slot).expect("every slot has a style")
    }
}

/// Default blur radius and pixelate block size, in px.
pub const DEFAULT_BLUR: f32 = 12.0;
/// Strength range offered in the properties panel.
pub const BLUR_RANGE: std::ops::RangeInclusive<f32> = 10.0..=60.0;
/// Magnification range offered in the properties panel.
pub const ZOOM_RANGE: std::ops::RangeInclusive<f32> = 1.5..=8.0;

/// Tool settings that are not part of [`Style`]: they become the new object's geometry.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToolOptions {
    pub shape: ShapeKind,
    pub sequence: StepSequence,
    pub pixelate: bool,
    pub blur: f32,
    /// Spotlight darkness, 0 to 1.
    pub dim: f32,
    /// Magnifier zoom factor.
    pub zoom: f32,
    pub circle: bool,
}

impl Default for ToolOptions {
    fn default() -> Self {
        Self {
            shape: ShapeKind::Rectangle,
            sequence: StepSequence::Numbers,
            pixelate: false,
            blur: DEFAULT_BLUR,
            dim: 0.6,
            zoom: 2.0,
            circle: true,
        }
    }
}

/// The colour swatches in the properties panel, as in the mock.
pub const SWATCHES: [Color; 8] = [
    Color::ANNOTATION_RED,
    Color::rgb(0xF5, 0x9E, 0x0B),
    Color::HIGHLIGHT_YELLOW,
    Color::rgb(0x22, 0xA0, 0x6B),
    Color::rgb(0x3B, 0x82, 0xF6),
    Color::rgb(0x8B, 0x6C, 0xFF),
    Color::WHITE,
    Color::rgb(0x11, 0x11, 0x11),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_are_unique_and_slots_match_tools() {
        let mut keys: Vec<char> = Tool::ALL.iter().map(|t| t.shortcut()).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), Tool::ALL.len());
        let styles = ToolStyles::default();
        for t in Tool::ALL {
            if let Some(s) = t.slot() {
                assert_eq!(styles.get(s), &s.default_style());
            }
        }
    }
}
