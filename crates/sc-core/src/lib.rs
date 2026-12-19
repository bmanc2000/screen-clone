//! The Screen Clone document model.
//!
//! A [`Document`] is one capture: the untouched base image's size, an optional crop, and an
//! ordered list of annotation [`Object`]s. Pixels live in `sc-format`'s archive; this crate only
//! describes them, so it builds and tests anywhere.

pub mod geometry;
pub mod object;
pub mod style;

use serde::{Deserialize, Serialize};

pub use geometry::{Point, Rect, Size};
pub use object::{Object, ObjectId, ObjectKind, ShapeKind, StepSequence};
pub use style::{Color, LineCap, ParseColorError, Style};

/// Where and when a capture was taken.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Metadata {
    /// RFC 3339 timestamp in UTC.
    pub captured_at: String,
    pub app_name: String,
    pub window_title: String,
    pub url: Option<String>,
    pub monitor: String,
    /// Windows display scale, 1.0 = 100 %.
    pub scale_factor: f32,
}

/// One capture and its annotations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Document {
    /// Size of `base.png` in pixels.
    pub canvas: Size,
    /// Non-destructive crop in base-image pixels; `None` shows the whole image.
    #[serde(default)]
    pub crop: Option<Rect>,
    /// Objects in z-order, back to front.
    #[serde(default)]
    pub objects: Vec<Object>,
    #[serde(default)]
    pub metadata: Metadata,
}

impl Document {
    pub fn new(canvas: Size) -> Self {
        Self {
            canvas,
            crop: None,
            objects: Vec::new(),
            metadata: Metadata::default(),
        }
    }

    /// The visible area: the crop clamped to the canvas, or the whole canvas.
    pub fn visible_rect(&self) -> Rect {
        #[allow(clippy::cast_precision_loss)] // canvas sizes are far below 2^24
        let full = Rect::new(
            0.0,
            0.0,
            self.canvas.width as f32,
            self.canvas.height as f32,
        );
        self.crop.and_then(|c| c.intersect(&full)).unwrap_or(full)
    }

    pub fn object(&self, id: ObjectId) -> Option<&Object> {
        self.objects.iter().find(|o| o.id == id)
    }

    /// The topmost visible object whose bounds contain `p`.
    pub fn hit_test(&self, p: Point) -> Option<ObjectId> {
        self.objects
            .iter()
            .rev()
            .find(|o| !o.hidden && o.bounds().contains(p))
            .map(|o| o.id)
    }

    /// The value the next step badge of `sequence` should show.
    pub fn next_step_value(&self, sequence: StepSequence) -> u32 {
        self.objects
            .iter()
            .filter_map(|o| match o.kind {
                ObjectKind::Step {
                    value, sequence: s, ..
                } if s == sequence => Some(value),
                _ => None,
            })
            .max()
            .map_or(1, |v| v + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc() -> Document {
        let mut d = Document::new(Size::new(100, 50));
        d.objects.push(Object::new(ObjectKind::Highlight {
            rect: Rect::new(0.0, 0.0, 50.0, 50.0),
        }));
        d.objects.push(Object::new(ObjectKind::Shape {
            rect: Rect::new(25.0, 0.0, 50.0, 50.0),
            shape: ShapeKind::Rectangle,
        }));
        d
    }

    #[test]
    fn hit_test_returns_topmost() {
        let d = doc();
        assert_eq!(d.hit_test(Point::new(30.0, 10.0)), Some(d.objects[1].id));
        assert_eq!(d.hit_test(Point::new(10.0, 10.0)), Some(d.objects[0].id));
        assert_eq!(d.hit_test(Point::new(90.0, 10.0)), None);
    }

    #[test]
    fn hidden_objects_are_not_hit() {
        let mut d = doc();
        d.objects[1].hidden = true;
        assert_eq!(d.hit_test(Point::new(30.0, 10.0)), Some(d.objects[0].id));
    }

    #[test]
    fn crop_is_clamped_to_canvas() {
        let mut d = doc();
        assert_eq!(d.visible_rect(), Rect::new(0.0, 0.0, 100.0, 50.0));
        d.crop = Some(Rect::new(80.0, 40.0, 50.0, 50.0));
        assert_eq!(d.visible_rect(), Rect::new(80.0, 40.0, 20.0, 10.0));
        d.crop = Some(Rect::new(200.0, 200.0, 5.0, 5.0));
        assert_eq!(d.visible_rect(), Rect::new(0.0, 0.0, 100.0, 50.0));
    }

    #[test]
    fn step_values_count_per_sequence() {
        let mut d = Document::new(Size::new(10, 10));
        assert_eq!(d.next_step_value(StepSequence::Numbers), 1);
        d.objects.push(Object::new(ObjectKind::Step {
            center: Point::default(),
            value: 2,
            sequence: StepSequence::Numbers,
        }));
        assert_eq!(d.next_step_value(StepSequence::Numbers), 3);
        assert_eq!(d.next_step_value(StepSequence::UpperLetters), 1);
    }

    #[test]
    fn document_round_trips_through_json() {
        let d = doc();
        let json = serde_json::to_string(&d).unwrap();
        let back: Document = serde_json::from_str(&json).unwrap();
        assert_eq!(back, d);
    }
}
