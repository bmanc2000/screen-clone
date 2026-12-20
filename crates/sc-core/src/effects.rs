//! Whole-image settings that apply on export: output scale ("Image size"), padding ("Canvas
//! size"), border, torn edge and drop shadow. They are parameters in `document.json`, applied
//! by the renderer after the annotations, so they stay editable. Every value read from a file
//! is range-checked by [`Effects::is_valid`] and [`valid_scale`], so a crafted file cannot ask
//! for an unbounded image.

use serde::{Deserialize, Serialize};

use crate::style::Color;

/// Largest padding per side, in output pixels.
pub const MAX_PADDING: u32 = 1000;
/// Largest border width, in output pixels.
pub const MAX_BORDER: u32 = 200;
/// Deepest torn edge, in output pixels.
pub const MAX_TORN_DEPTH: u32 = 100;
/// Largest shadow blur radius, in output pixels.
pub const MAX_SHADOW_BLUR: u32 = 100;
/// Largest shadow offset on either axis, in output pixels.
pub const MAX_SHADOW_OFFSET: i32 = 100;
/// Output scale range ("Image size"), as a factor of the visible area.
pub const SCALE_RANGE: std::ops::RangeInclusive<f32> = 0.05..=8.0;
/// Largest exported side, in pixels.
pub const MAX_OUTPUT_SIDE: u32 = 16_384;
/// Most exported pixels (256 MiB as RGBA).
pub const MAX_OUTPUT_PIXELS: u64 = 1 << 26;

/// Plain space added around the image (canvas size), before the border.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Padding {
    pub size: u32,
    /// Transparent leaves the space see-through in PNG and WebP (white in JPEG and BMP).
    pub color: Color,
}

/// A solid frame around the image (and its padding).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Border {
    pub width: u32,
    pub color: Color,
}

/// Ragged, torn-paper edges on the chosen sides.
#[allow(clippy::struct_excessive_bools)] // one switch per side, as the UI shows them
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TornEdge {
    pub top: bool,
    pub right: bool,
    pub bottom: bool,
    pub left: bool,
    /// How far the tears reach into the image, in output pixels.
    pub depth: u32,
}

impl Default for TornEdge {
    fn default() -> Self {
        Self {
            top: false,
            right: false,
            bottom: true,
            left: false,
            depth: 12,
        }
    }
}

/// A soft drop shadow behind the image.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Shadow {
    pub offset_x: i32,
    pub offset_y: i32,
    pub blur: u32,
    pub color: Color,
}

impl Default for Shadow {
    fn default() -> Self {
        Self {
            offset_x: 4,
            offset_y: 6,
            blur: 14,
            color: Color::rgba(0, 0, 0, 110),
        }
    }
}

/// The effects of a document; every part is optional and off by default.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Effects {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub padding: Option<Padding>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub border: Option<Border>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub torn_edge: Option<TornEdge>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shadow: Option<Shadow>,
}

/// Extra output pixels on each side: `[top, right, bottom, left]`.
pub type Margins = [u32; 4];

impl Effects {
    /// True when no effect is on.
    pub fn is_none(&self) -> bool {
        *self == Self::default()
    }

    /// True when every value is within its limit.
    pub fn is_valid(&self) -> bool {
        self.padding.is_none_or(|p| p.size <= MAX_PADDING)
            && self.border.is_none_or(|b| b.width <= MAX_BORDER)
            && self.torn_edge.is_none_or(|t| t.depth <= MAX_TORN_DEPTH)
            && self.shadow.is_none_or(|s| {
                s.blur <= MAX_SHADOW_BLUR
                    && s.offset_x.abs() <= MAX_SHADOW_OFFSET
                    && s.offset_y.abs() <= MAX_SHADOW_OFFSET
            })
    }

    /// Padding plus border, the same on every side.
    pub fn frame(&self) -> u32 {
        self.padding.map_or(0, |p| p.size) + self.border.map_or(0, |b| b.width)
    }

    /// How far the shadow reaches past the framed image on each side: `[top, right, bottom,
    /// left]`.
    pub fn shadow_margins(&self) -> Margins {
        let Some(s) = self.shadow else {
            return [0; 4];
        };
        let b = i64::from(s.blur);
        let (dx, dy) = (i64::from(s.offset_x), i64::from(s.offset_y));
        let m = |v: i64| u32::try_from(v.max(0)).unwrap_or(0);
        [m(b - dy), m(b + dx), m(b + dy), m(b - dx)]
    }

    /// Everything the effects add around the scaled image: `[top, right, bottom, left]`.
    pub fn margins(&self) -> Margins {
        let f = self.frame();
        let s = self.shadow_margins();
        [f + s[0], f + s[1], f + s[2], f + s[3]]
    }
}

/// True for an output scale [`SCALE_RANGE`] allows.
pub fn valid_scale(scale: f32) -> bool {
    scale.is_finite() && SCALE_RANGE.contains(&scale)
}

/// `n` pixels scaled by `scale`, rounded, at least 1.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
pub fn scaled(n: u32, scale: f32) -> u32 {
    let v = (f64::from(n) * f64::from(scale)).round();
    if v >= f64::from(u32::MAX) {
        u32::MAX
    } else {
        (v as u32).max(1)
    }
}

/// True when a `width`×`height` export is within [`MAX_OUTPUT_SIDE`] and
/// [`MAX_OUTPUT_PIXELS`].
pub fn output_fits(width: u64, height: u64) -> bool {
    let side = u64::from(MAX_OUTPUT_SIDE);
    width <= side && height <= side && width * height <= MAX_OUTPUT_PIXELS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn margins_add_frame_and_shadow() {
        let fx = Effects {
            padding: Some(Padding {
                size: 10,
                color: Color::WHITE,
            }),
            border: Some(Border {
                width: 2,
                color: Color::BLACK,
            }),
            shadow: Some(Shadow {
                offset_x: 4,
                offset_y: -3,
                blur: 6,
                color: Color::BLACK,
            }),
            ..Effects::default()
        };
        assert_eq!(fx.frame(), 12);
        assert_eq!(fx.shadow_margins(), [9, 10, 3, 2]);
        assert_eq!(fx.margins(), [21, 22, 15, 14]);
        let far = Effects {
            shadow: Some(Shadow {
                offset_x: 20,
                offset_y: 0,
                blur: 5,
                color: Color::BLACK,
            }),
            ..Effects::default()
        };
        assert_eq!(far.shadow_margins(), [5, 25, 5, 0]);
    }

    #[test]
    fn limits_are_checked() {
        assert!(Effects::default().is_valid() && Effects::default().is_none());
        let bad = [
            Effects {
                border: Some(Border {
                    width: MAX_BORDER + 1,
                    color: Color::BLACK,
                }),
                ..Effects::default()
            },
            Effects {
                torn_edge: Some(TornEdge {
                    depth: MAX_TORN_DEPTH + 1,
                    ..TornEdge::default()
                }),
                ..Effects::default()
            },
            Effects {
                shadow: Some(Shadow {
                    offset_x: -MAX_SHADOW_OFFSET - 1,
                    ..Shadow::default()
                }),
                ..Effects::default()
            },
            Effects {
                padding: Some(Padding {
                    size: MAX_PADDING + 1,
                    color: Color::WHITE,
                }),
                ..Effects::default()
            },
        ];
        for fx in bad {
            assert!(!fx.is_valid(), "{fx:?}");
        }
        assert!(!valid_scale(0.0) && !valid_scale(f32::NAN) && !valid_scale(9.0));
        assert!(valid_scale(1.0));
        assert_eq!(scaled(100, 0.5), 50);
        assert_eq!(scaled(1, 0.05), 1);
        assert!(output_fits(16_384, 4096) && !output_fits(16_385, 1));
        assert!(!output_fits(16_384, 16_384));
    }

    #[test]
    fn json_leaves_out_what_is_off() {
        let v = serde_json::to_value(Effects::default()).unwrap();
        assert_eq!(v, serde_json::json!({}));
        let fx = Effects {
            torn_edge: Some(TornEdge::default()),
            ..Effects::default()
        };
        let v = serde_json::to_value(fx).unwrap();
        assert_eq!(v["tornEdge"]["depth"], 12);
        assert_eq!(serde_json::from_value::<Effects>(v).unwrap(), fx);
    }
}
