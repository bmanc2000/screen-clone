//! Colours and drawing styles shared by annotation objects.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// An sRGB colour with straight (non-premultiplied) alpha.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const TRANSPARENT: Self = Self::rgba(0, 0, 0, 0);
    pub const WHITE: Self = Self::rgb(255, 255, 255);
    pub const BLACK: Self = Self::rgb(0, 0, 0);
    /// Default annotation red from the spec (#E5484D).
    pub const ANNOTATION_RED: Self = Self::rgb(0xE5, 0x48, 0x4D);
    /// Default highlight yellow from the spec (#FFD23F).
    pub const HIGHLIGHT_YELLOW: Self = Self::rgb(0xFF, 0xD2, 0x3F);
}

/// Error returned when a colour string is not `#RRGGBB` or `#RRGGBBAA`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid colour {0:?}: expected #RRGGBB or #RRGGBBAA")]
pub struct ParseColorError(String);

impl FromStr for Color {
    type Err = ParseColorError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let err = || ParseColorError(s.to_owned());
        let hex = s.strip_prefix('#').ok_or_else(err)?;
        if !(hex.len() == 6 || hex.len() == 8) || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(err());
        }
        let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).map_err(|_| err());
        let a = if hex.len() == 8 { byte(6)? } else { 255 };
        Ok(Self::rgba(byte(0)?, byte(2)?, byte(4)?, a))
    }
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{:02X}{:02X}{:02X}", self.r, self.g, self.b)?;
        if self.a != 255 {
            write!(f, "{:02X}", self.a)?;
        }
        Ok(())
    }
}

impl Serialize for Color {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Color {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// How the end of a line is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LineCap {
    #[default]
    None,
    Arrow,
    Dot,
}

/// Stroke, fill and text settings for an object. Not every field applies to every object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Style {
    pub stroke: Color,
    pub stroke_width: f32,
    pub fill: Color,
    /// 0.0 transparent to 1.0 opaque, applied to the whole object.
    pub opacity: f32,
    /// A contrasting outline drawn under the stroke so it reads on any background.
    pub outline: Option<Color>,
    pub shadow: bool,
    pub start_cap: LineCap,
    pub end_cap: LineCap,
    pub font_family: String,
    pub font_size: f32,
    pub bold: bool,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            stroke: Color::ANNOTATION_RED,
            stroke_width: 4.0,
            fill: Color::TRANSPARENT,
            opacity: 1.0,
            outline: Some(Color::WHITE),
            shadow: false,
            start_cap: LineCap::None,
            end_cap: LineCap::Arrow,
            font_family: "Segoe UI".to_owned(),
            font_size: 18.0,
            bold: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_prints_hex() {
        let c: Color = "#E5484D".parse().unwrap();
        assert_eq!(c, Color::ANNOTATION_RED);
        assert_eq!(c.to_string(), "#E5484D");
        let t: Color = "#00000080".parse().unwrap();
        assert_eq!(t.a, 0x80);
        assert_eq!(t.to_string(), "#00000080");
    }

    #[test]
    fn rejects_bad_hex() {
        for bad in ["E5484D", "#E548", "#GG0000", "#E5484D0", "#ééé", "#+1+2+3"] {
            assert!(bad.parse::<Color>().is_err(), "{bad} should fail");
        }
    }

    #[test]
    fn style_json_uses_hex_colours() {
        let json = serde_json::to_value(Style::default()).unwrap();
        assert_eq!(json["stroke"], "#E5484D");
        assert_eq!(json["endCap"], "arrow");
    }

    #[test]
    fn missing_style_fields_take_defaults() {
        let s: Style = serde_json::from_str(r##"{"stroke":"#000000"}"##).unwrap();
        assert_eq!(s.stroke, Color::BLACK);
        assert!((s.stroke_width - 4.0).abs() < f32::EPSILON);
    }
}
