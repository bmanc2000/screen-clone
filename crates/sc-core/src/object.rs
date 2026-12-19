//! Annotation objects. Each is stored as a separate, editable item in a document.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::geometry::{Point, Rect};
use crate::style::Style;

/// Stable identity of an object inside a document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ObjectId(pub Uuid);

impl ObjectId {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}

impl Default for ObjectId {
    fn default() -> Self {
        Self::new()
    }
}

/// Outline shapes drawn by the Shape tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ShapeKind {
    #[default]
    Rectangle,
    RoundedRectangle,
    Ellipse,
}

/// How a step badge counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StepSequence {
    #[default]
    Numbers,
    UpperLetters,
    LowerLetters,
}

/// What an object is, with the geometry that kind needs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ObjectKind {
    /// A straight or curved arrow. `control` bends it when present.
    Arrow {
        start: Point,
        end: Point,
        control: Option<Point>,
    },
    Line {
        start: Point,
        end: Point,
    },
    Shape {
        rect: Rect,
        shape: ShapeKind,
    },
    Text {
        rect: Rect,
        text: String,
    },
    /// A text bubble with a tail pointing at `tail`.
    Callout {
        rect: Rect,
        text: String,
        tail: Point,
    },
    /// A numbered badge; `value` is its position in the sequence, starting at 1.
    Step {
        center: Point,
        value: u32,
        sequence: StepSequence,
    },
    Highlight {
        rect: Rect,
    },
    /// Blur (radius in px) or pixelate (block size in px) of the base image under `rect`.
    Blur {
        rect: Rect,
        radius: f32,
        pixelate: bool,
    },
    /// Dims everything outside `rect`.
    Spotlight {
        rect: Rect,
        dim: f32,
    },
    /// Shows `source` scaled up inside `rect`.
    Magnify {
        source: Rect,
        rect: Rect,
        circle: bool,
    },
    Pen {
        points: Vec<Point>,
    },
    /// A bitmap stored in the archive's `assets/` folder by SHA-256 hash, such as the cursor.
    Image {
        rect: Rect,
        asset: String,
    },
}

impl ObjectKind {
    /// The `type` tags this build understands, as written in `document.json`.
    pub const KNOWN_TYPES: [&'static str; 12] = [
        "arrow",
        "line",
        "shape",
        "text",
        "callout",
        "step",
        "highlight",
        "blur",
        "spotlight",
        "magnify",
        "pen",
        "image",
    ];

    pub fn is_known_type(tag: &str) -> bool {
        Self::KNOWN_TYPES.contains(&tag)
    }
}

/// One annotation on the canvas.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Object {
    pub id: ObjectId,
    #[serde(flatten)]
    pub kind: ObjectKind,
    #[serde(default)]
    pub style: Style,
    /// Rotation in degrees, clockwise, around the bounds' centre.
    #[serde(default)]
    pub rotation: f32,
    #[serde(default)]
    pub locked: bool,
    #[serde(default)]
    pub hidden: bool,
}

impl Object {
    pub fn new(kind: ObjectKind) -> Self {
        Self {
            id: ObjectId::new(),
            kind,
            style: Style::default(),
            rotation: 0.0,
            locked: false,
            hidden: false,
        }
    }

    /// Diameter of a step badge: scales with the font, never below 26 px.
    pub fn step_diameter(&self) -> f32 {
        (self.style.font_size * 1.5).max(26.0)
    }

    /// True when every coordinate is finite and every rectangle has a non-negative size.
    pub fn is_valid(&self) -> bool {
        let pts_ok = |ps: &[Point]| ps.iter().all(|p| p.is_finite());
        let geometry = match &self.kind {
            ObjectKind::Arrow {
                start,
                end,
                control,
            } => pts_ok(&[*start, *end]) && control.is_none_or(Point::is_finite),
            ObjectKind::Line { start, end } => pts_ok(&[*start, *end]),
            ObjectKind::Shape { rect, .. }
            | ObjectKind::Text { rect, .. }
            | ObjectKind::Highlight { rect }
            | ObjectKind::Image { rect, .. } => rect.is_valid(),
            ObjectKind::Callout { rect, tail, .. } => rect.is_valid() && tail.is_finite(),
            ObjectKind::Step { center, .. } => center.is_finite(),
            ObjectKind::Blur { rect, radius, .. } => {
                rect.is_valid() && radius.is_finite() && *radius >= 0.0
            }
            ObjectKind::Spotlight { rect, dim } => rect.is_valid() && dim.is_finite(),
            ObjectKind::Magnify { source, rect, .. } => source.is_valid() && rect.is_valid(),
            ObjectKind::Pen { points } => pts_ok(points),
        };
        geometry
            && self.rotation.is_finite()
            && self.style.stroke_width.is_finite()
            && self.style.font_size.is_finite()
            && self.style.opacity.is_finite()
    }

    /// The axis-aligned box the object occupies, ignoring stroke width and rotation.
    pub fn bounds(&self) -> Rect {
        match &self.kind {
            ObjectKind::Arrow {
                start,
                end,
                control,
            } => {
                let r = Rect::from_points(*start, *end);
                control.map_or(r, |c| r.union(&Rect::new(c.x, c.y, 0.0, 0.0)))
            }
            ObjectKind::Line { start, end } => Rect::from_points(*start, *end),
            ObjectKind::Shape { rect, .. }
            | ObjectKind::Text { rect, .. }
            | ObjectKind::Highlight { rect }
            | ObjectKind::Blur { rect, .. }
            | ObjectKind::Spotlight { rect, .. }
            | ObjectKind::Magnify { rect, .. }
            | ObjectKind::Image { rect, .. } => *rect,
            ObjectKind::Callout { rect, tail, .. } => {
                rect.union(&Rect::new(tail.x, tail.y, 0.0, 0.0))
            }
            ObjectKind::Step { center, .. } => {
                let d = self.step_diameter();
                Rect::new(center.x - d / 2.0, center.y - d / 2.0, d, d)
            }
            ObjectKind::Pen { points } => points
                .iter()
                .map(|p| Rect::new(p.x, p.y, 0.0, 0.0))
                .reduce(|a, b| a.union(&b))
                .unwrap_or_default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_is_tagged_and_flat() {
        let o = Object::new(ObjectKind::Shape {
            rect: Rect::new(1.0, 2.0, 3.0, 4.0),
            shape: ShapeKind::Ellipse,
        });
        let v = serde_json::to_value(&o).unwrap();
        assert_eq!(v["type"], "shape");
        assert_eq!(v["shape"], "ellipse");
        assert_eq!(v["rect"]["width"], 3.0);
        let back: Object = serde_json::from_value(v).unwrap();
        assert_eq!(back, o);
    }

    #[test]
    fn bounds_cover_arrow_control_point() {
        let o = Object::new(ObjectKind::Arrow {
            start: Point::new(0.0, 0.0),
            end: Point::new(10.0, 10.0),
            control: Some(Point::new(20.0, -5.0)),
        });
        assert_eq!(o.bounds(), Rect::new(0.0, -5.0, 20.0, 15.0));
    }

    #[test]
    fn known_types_match_serde_tags() {
        let samples = [
            ObjectKind::Arrow {
                start: Point::default(),
                end: Point::default(),
                control: None,
            },
            ObjectKind::Line {
                start: Point::default(),
                end: Point::default(),
            },
            ObjectKind::Shape {
                rect: Rect::default(),
                shape: ShapeKind::Rectangle,
            },
            ObjectKind::Text {
                rect: Rect::default(),
                text: String::new(),
            },
            ObjectKind::Callout {
                rect: Rect::default(),
                text: String::new(),
                tail: Point::default(),
            },
            ObjectKind::Step {
                center: Point::default(),
                value: 1,
                sequence: StepSequence::Numbers,
            },
            ObjectKind::Highlight {
                rect: Rect::default(),
            },
            ObjectKind::Blur {
                rect: Rect::default(),
                radius: 4.0,
                pixelate: false,
            },
            ObjectKind::Spotlight {
                rect: Rect::default(),
                dim: 0.5,
            },
            ObjectKind::Magnify {
                source: Rect::default(),
                rect: Rect::default(),
                circle: true,
            },
            ObjectKind::Pen { points: vec![] },
            ObjectKind::Image {
                rect: Rect::default(),
                asset: String::new(),
            },
        ];
        let tags: Vec<String> = samples
            .into_iter()
            .map(|k| {
                serde_json::to_value(Object::new(k)).unwrap()["type"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect();
        assert_eq!(tags, ObjectKind::KNOWN_TYPES);
    }

    #[test]
    fn step_bounds_grow_with_font() {
        let mut o = Object::new(ObjectKind::Step {
            center: Point::new(100.0, 100.0),
            value: 1,
            sequence: StepSequence::Numbers,
        });
        assert!((o.bounds().width - 27.0).abs() < 0.01); // 18 px font * 1.5
        o.style.font_size = 40.0;
        assert!((o.bounds().width - 60.0).abs() < 0.01);
    }

    #[test]
    fn empty_pen_has_empty_bounds() {
        assert_eq!(
            Object::new(ObjectKind::Pen { points: vec![] }).bounds(),
            Rect::default()
        );
    }

    #[test]
    fn minimal_json_fills_defaults() {
        let json = r#"{"id":"6f1c0a52-9a0e-4d34-9a51-2f6a8f0f2a11","type":"highlight","rect":{"x":0,"y":0,"width":5,"height":5}}"#;
        let o: Object = serde_json::from_str(json).unwrap();
        assert!(!o.hidden && !o.locked);
        assert!(matches!(o.kind, ObjectKind::Highlight { .. }));
    }
}
