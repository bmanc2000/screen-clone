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

/// Largest blur radius or pixelate block size read from a file, in px.
pub const MAX_BLUR: f32 = 250.0;
/// Highest step number read from a file.
pub const MAX_STEP: u32 = 99_999;
/// Most points in one pen stroke read from a file.
pub const MAX_PEN_POINTS: usize = 100_000;
/// Largest stroke width or font size read from a file, in px.
pub const MAX_STYLE_SIZE: f32 = 1000.0;

impl StepSequence {
    /// The badge text for `value` (1-based): `1, 2, 3…`, `A…Z, AA, AB…` or `a…z, aa…`.
    pub fn label(self, value: u32) -> String {
        match self {
            Self::Numbers => value.to_string(),
            Self::UpperLetters | Self::LowerLetters => {
                let base = if self == Self::UpperLetters {
                    b'A'
                } else {
                    b'a'
                };
                // Bijective base 26: 1 = A, 26 = Z, 27 = AA.
                let mut n = value.max(1);
                let mut out = Vec::new();
                while n > 0 {
                    n -= 1;
                    out.push(base + u8::try_from(n % 26).unwrap_or(0));
                    n /= 26;
                }
                out.reverse();
                String::from_utf8(out).unwrap_or_default()
            }
        }
    }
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

    /// Applies `f` to every point that positions the object, including both corners of each
    /// rectangle (rectangles are rebuilt from their mapped corners, so they stay normalised).
    pub fn map_points(&mut self, mut f: impl FnMut(Point) -> Point) {
        let mut rect = |r: &mut Rect| {
            *r = Rect::from_points(
                f(Point::new(r.x, r.y)),
                f(Point::new(r.right(), r.bottom())),
            );
        };
        match self {
            ObjectKind::Arrow {
                start,
                end,
                control,
            } => {
                *start = f(*start);
                *end = f(*end);
                if let Some(c) = control {
                    *c = f(*c);
                }
            }
            ObjectKind::Line { start, end } => {
                *start = f(*start);
                *end = f(*end);
            }
            ObjectKind::Shape { rect: r, .. }
            | ObjectKind::Text { rect: r, .. }
            | ObjectKind::Highlight { rect: r }
            | ObjectKind::Blur { rect: r, .. }
            | ObjectKind::Spotlight { rect: r, .. }
            | ObjectKind::Image { rect: r, .. }
            // A magnifier's `source` points into the base image, not at where the lens sits,
            // so it stays put.
            | ObjectKind::Magnify { rect: r, .. } => rect(r),
            ObjectKind::Callout { rect: r, tail, .. } => {
                rect(r);
                *tail = f(*tail);
            }
            ObjectKind::Step { center, .. } => *center = f(*center),
            ObjectKind::Pen { points } => {
                for p in points {
                    *p = f(*p);
                }
            }
        }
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

    /// True when every coordinate is finite, every rectangle has a non-negative size, the stroke
    /// width is non-negative, the font size positive, the opacity within 0–1, and each kind's
    /// parameters within their limits ([`MAX_BLUR`], [`MAX_STEP`], [`MAX_PEN_POINTS`],
    /// [`MAX_STYLE_SIZE`]), so a crafted file cannot ask the renderer for unbounded work.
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
            ObjectKind::Step { center, value, .. } => {
                center.is_finite() && (1..=MAX_STEP).contains(value)
            }
            ObjectKind::Blur { rect, radius, .. } => {
                rect.is_valid() && (0.0..=MAX_BLUR).contains(radius)
            }
            ObjectKind::Spotlight { rect, dim } => rect.is_valid() && (0.0..=1.0).contains(dim),
            ObjectKind::Magnify { source, rect, .. } => source.is_valid() && rect.is_valid(),
            ObjectKind::Pen { points } => points.len() <= MAX_PEN_POINTS && pts_ok(points),
        };
        geometry
            && self.rotation.is_finite()
            && (0.0..=MAX_STYLE_SIZE).contains(&self.style.stroke_width)
            && self.style.font_size > 0.0
            && self.style.font_size <= MAX_STYLE_SIZE
            && (0.0..=1.0).contains(&self.style.opacity)
    }

    /// A copy moved by `(dx, dy)`.
    #[must_use]
    pub fn translated(&self, dx: f32, dy: f32) -> Self {
        let mut o = self.clone();
        o.kind.map_points(|p| p.offset(dx, dy));
        o
    }

    /// A copy whose [`bounds`](Self::bounds) are stretched onto `target`. Points keep their
    /// relative position inside the bounds; along an axis where the bounds have no extent (a
    /// horizontal line, say) the object is only moved. Step badges keep their size and centre on
    /// `target`.
    #[must_use]
    pub fn with_bounds(&self, target: Rect) -> Self {
        let from = self.bounds();
        let axis = |v: f32, from0: f32, from_len: f32, to0: f32, to_len: f32| {
            if from_len > f32::EPSILON {
                to0 + (v - from0) * (to_len / from_len)
            } else {
                to0 + (v - from0)
            }
        };
        let mut o = self.clone();
        if let ObjectKind::Step { center, .. } = &mut o.kind {
            *center = Point::new(
                target.x + target.width / 2.0,
                target.y + target.height / 2.0,
            );
            return o;
        }
        o.kind.map_points(|p| {
            Point::new(
                axis(p.x, from.x, from.width, target.x, target.width),
                axis(p.y, from.y, from.height, target.y, target.height),
            )
        });
        o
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
    fn out_of_range_style_values_are_invalid() {
        let ok = Object::new(ObjectKind::Highlight {
            rect: Rect::new(0.0, 0.0, 1.0, 1.0),
        });
        assert!(ok.is_valid());
        for f in [
            |o: &mut Object| o.style.stroke_width = -1.0,
            |o: &mut Object| o.style.opacity = 1.5,
            |o: &mut Object| o.style.opacity = -0.1,
            |o: &mut Object| o.style.font_size = 0.0,
            |o: &mut Object| o.style.font_size = 1e9,
            |o: &mut Object| o.style.stroke_width = f32::INFINITY,
        ] {
            let mut o = ok.clone();
            f(&mut o);
            assert!(!o.is_valid());
        }
    }

    #[test]
    fn translate_moves_every_point() {
        let o = Object::new(ObjectKind::Arrow {
            start: Point::new(1.0, 2.0),
            end: Point::new(5.0, 6.0),
            control: Some(Point::new(3.0, 0.0)),
        });
        let t = o.translated(10.0, -2.0);
        assert_eq!(t.bounds(), Rect::new(11.0, -2.0, 4.0, 6.0));
        assert_eq!(t.id, o.id);
    }

    #[test]
    fn with_bounds_scales_points_into_the_target() {
        let o = Object::new(ObjectKind::Line {
            start: Point::new(0.0, 0.0),
            end: Point::new(10.0, 20.0),
        });
        let r = o.with_bounds(Rect::new(100.0, 100.0, 20.0, 10.0));
        assert_eq!(
            r.kind,
            ObjectKind::Line {
                start: Point::new(100.0, 100.0),
                end: Point::new(120.0, 110.0)
            }
        );
        let s = Object::new(ObjectKind::Shape {
            rect: Rect::new(0.0, 0.0, 4.0, 4.0),
            shape: ShapeKind::Ellipse,
        });
        assert_eq!(
            s.with_bounds(Rect::new(1.0, 2.0, 3.0, 4.0)).bounds(),
            Rect::new(1.0, 2.0, 3.0, 4.0)
        );
    }

    #[test]
    fn with_bounds_moves_flat_objects_without_dividing_by_zero() {
        let o = Object::new(ObjectKind::Line {
            start: Point::new(0.0, 5.0),
            end: Point::new(10.0, 5.0),
        });
        let r = o.with_bounds(Rect::new(0.0, 8.0, 20.0, 0.0));
        assert!(r.is_valid());
        assert_eq!(r.bounds(), Rect::new(0.0, 8.0, 20.0, 0.0));
    }

    #[test]
    fn step_resize_recentres_without_scaling() {
        let o = Object::new(ObjectKind::Step {
            center: Point::new(10.0, 10.0),
            value: 1,
            sequence: StepSequence::Numbers,
        });
        let r = o.with_bounds(Rect::new(100.0, 100.0, 50.0, 50.0));
        assert_eq!(
            r.kind,
            ObjectKind::Step {
                center: Point::new(125.0, 125.0),
                value: 1,
                sequence: StepSequence::Numbers
            }
        );
    }

    #[test]
    fn magnify_source_stays_put_when_the_lens_moves() {
        let src = Rect::new(0.0, 0.0, 5.0, 5.0);
        let o = Object::new(ObjectKind::Magnify {
            source: src,
            rect: Rect::new(10.0, 10.0, 20.0, 20.0),
            circle: true,
        });
        let ObjectKind::Magnify { source, rect, .. } = o.translated(5.0, 5.0).kind else {
            unreachable!()
        };
        assert_eq!(source, src);
        assert_eq!(rect, Rect::new(15.0, 15.0, 20.0, 20.0));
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
    fn parameters_from_files_are_range_checked() {
        let bad = [
            ObjectKind::Blur {
                rect: Rect::default(),
                radius: MAX_BLUR + 1.0,
                pixelate: true,
            },
            ObjectKind::Blur {
                rect: Rect::default(),
                radius: f32::NAN,
                pixelate: false,
            },
            ObjectKind::Step {
                center: Point::default(),
                value: 0,
                sequence: StepSequence::Numbers,
            },
            ObjectKind::Step {
                center: Point::default(),
                value: MAX_STEP + 1,
                sequence: StepSequence::Numbers,
            },
            ObjectKind::Spotlight {
                rect: Rect::default(),
                dim: 1.5,
            },
            ObjectKind::Pen {
                points: vec![Point::default(); MAX_PEN_POINTS + 1],
            },
        ];
        for k in bad {
            assert!(!Object::new(k.clone()).is_valid(), "{k:?}");
        }
        assert!(
            Object::new(ObjectKind::Pen {
                points: vec![Point::default(); MAX_PEN_POINTS]
            })
            .is_valid()
        );
    }

    #[test]
    fn step_labels() {
        assert_eq!(StepSequence::Numbers.label(12), "12");
        assert_eq!(StepSequence::UpperLetters.label(1), "A");
        assert_eq!(StepSequence::UpperLetters.label(26), "Z");
        assert_eq!(StepSequence::UpperLetters.label(27), "AA");
        assert_eq!(StepSequence::LowerLetters.label(28), "ab");
        assert_eq!(StepSequence::LowerLetters.label(MAX_STEP).len(), 4);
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
