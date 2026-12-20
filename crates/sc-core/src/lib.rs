//! The Screen Clone document model.
//!
//! A [`Document`] is one capture: the untouched base image's size, an optional crop, and an
//! ordered list of annotation [`Object`]s. Pixels live in `sc-format`'s archive; this crate only
//! describes them, so it builds and tests anywhere.

pub mod command;
pub mod effects;
pub mod geometry;
pub mod object;
pub mod slot;
pub mod style;

use serde::{Deserialize, Serialize};

pub use command::{Command, CommandError, History};
pub use effects::{Border, Effects, Padding, Shadow, TornEdge};
pub use geometry::{Point, Rect, Size};
pub use object::{Object, ObjectId, ObjectKind, ShapeKind, StepSequence};
pub use slot::StyleSlot;
pub use style::{Color, LineCap, ParseColorError, Style};

/// Major version of the `document.json` layout. Readers reject a higher major version.
pub const DOCUMENT_FORMAT_VERSION: u32 = 1;

/// Where and when a capture was taken. Stored in the archive's `metadata.json`, apart from
/// `document.json`, so `Document`'s JSON does not include it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Metadata {
    /// RFC 3339 timestamp in UTC.
    pub captured_at: String,
    pub app_name: String,
    pub window_title: String,
    pub url: Option<String>,
    pub monitor: String,
    /// Windows display scale, 1.0 = 100 %. Never zero.
    pub scale_factor: f32,
    /// Library tags, in the order they were added. Kept in the file (not only the library
    /// index) so a rebuilt index keeps them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Marked as a favourite in the library.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub favorite: bool,
}

impl Default for Metadata {
    fn default() -> Self {
        Self {
            captured_at: String::new(),
            app_name: String::new(),
            window_title: String::new(),
            url: None,
            monitor: String::new(),
            scale_factor: 1.0,
            tags: Vec::new(),
            favorite: false,
        }
    }
}

/// Why a document cannot be saved or was rejected on load.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ValidationError {
    #[error("document format version {found} is newer than this app supports ({supported})")]
    UnsupportedVersion { found: u32, supported: u32 },
    #[error("object {0:?} has a non-finite or negative coordinate")]
    BadGeometry(ObjectId),
    #[error("the crop rectangle has a non-finite or negative value")]
    BadCrop,
    #[error("scale factor must be a positive finite number, got {0}")]
    BadScale(f32),
    #[error("an effect or the image size is out of range")]
    BadEffects,
    #[error("the document has {0} objects; at most {MAX_OBJECTS} are supported")]
    TooManyObjects(usize),
}

/// Most objects (known and unknown) one document may hold. Each blur or magnifier costs a pass
/// over the base image, so a crafted file with a huge count could otherwise hang or exhaust
/// memory on open or when its thumbnail is rendered.
pub const MAX_OBJECTS: usize = 5_000;

/// One capture and its annotations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Document {
    /// See [`DOCUMENT_FORMAT_VERSION`].
    #[serde(default = "default_version")]
    pub format_version: u32,
    /// The document's identity, assigned once when it is created ([`Document::new`]) and kept
    /// through every save, move and tag change. A save only ever replaces a file holding the
    /// same id, so it can never overwrite another capture that happens to sit at the path it
    /// expected (a stale path after a move, or a freed name reused). `None` only in files
    /// written before ids existed; such a file never matches any document, not even itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<DocumentId>,
    /// Size of `base.png` in pixels.
    pub canvas: Size,
    /// Non-destructive crop in base-image pixels; `None` shows the whole image.
    #[serde(default)]
    pub crop: Option<Rect>,
    /// Objects in z-order, back to front.
    #[serde(default)]
    pub objects: Vec<Object>,
    /// Border, padding, torn edge and shadow, applied on export. Added in M4 within format
    /// version 1 (older builds ignore it).
    #[serde(default, skip_serializing_if = "Effects::is_none")]
    pub effects: Effects,
    /// Output scale ("Image size"): the export is the visible area times this factor. `None`
    /// is 1. Added in M4 within format version 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f32>,
    /// Objects of a type this build does not know, from a newer app of the same major version.
    /// Kept as JSON and written back on save, after the known objects, so nothing is lost.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        rename = "unknownObjects"
    )]
    pub unknown_objects: Vec<serde_json::Value>,
    /// Lives in `metadata.json`; see [`Metadata`].
    #[serde(skip)]
    pub metadata: Metadata,
}

/// The identity of a [`Document`]: a random (v4) UUID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DocumentId(pub uuid::Uuid);

impl DocumentId {
    /// A new, random id.
    pub fn new() -> Self {
        Self(uuid::Uuid::new_v4())
    }
}

impl Default for DocumentId {
    fn default() -> Self {
        Self::new()
    }
}

impl Document {
    /// True when `self` and `other` are known to be the same document: both have an id and
    /// the ids are equal. A missing id never matches.
    pub fn same_identity(&self, other: &Self) -> bool {
        self.id.is_some() && self.id == other.id
    }
}

fn default_version() -> u32 {
    DOCUMENT_FORMAT_VERSION
}

/// The JSON shape of [`Document`]: unknown object types are split off instead of failing.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawDocument {
    #[serde(default = "default_version")]
    format_version: u32,
    #[serde(default)]
    id: Option<DocumentId>,
    canvas: Size,
    #[serde(default)]
    crop: Option<Rect>,
    #[serde(default)]
    objects: Vec<serde_json::Value>,
    #[serde(default)]
    effects: Effects,
    #[serde(default)]
    scale: Option<f32>,
    #[serde(default)]
    unknown_objects: Vec<serde_json::Value>,
}

impl Document {
    /// Reads `document.json`, keeping objects of unknown types instead of failing on them.
    ///
    /// # Errors
    /// Fails on malformed JSON, a newer major format version, or invalid geometry.
    pub fn from_json(json: &str) -> Result<Self, DocumentError> {
        let raw: RawDocument = serde_json::from_str(json)?;
        let mut objects = Vec::with_capacity(raw.objects.len());
        let mut unknown_objects = raw.unknown_objects;
        for value in raw.objects {
            match serde_json::from_value::<Object>(value.clone()) {
                Ok(o) => objects.push(o),
                Err(e) if is_known_type(&value) => return Err(e.into()),
                Err(_) => unknown_objects.push(value),
            }
        }
        let doc = Self {
            format_version: raw.format_version,
            id: raw.id,
            canvas: raw.canvas,
            crop: raw.crop,
            objects,
            effects: raw.effects,
            scale: raw.scale,
            unknown_objects,
            metadata: Metadata::default(),
        };
        doc.validate()?;
        Ok(doc)
    }

    /// Writes `document.json`.
    ///
    /// # Errors
    /// Fails when the document is invalid; see [`Document::validate`].
    pub fn to_json(&self) -> Result<String, DocumentError> {
        self.validate()?;
        let mut value = serde_json::to_value(self)?;
        // Unknown objects go back into `objects` so a newer app sees them where it expects.
        if let (Some(objects), Some(unknown)) = (
            value.get("objects").cloned(),
            value
                .as_object_mut()
                .and_then(|m| m.remove("unknownObjects")),
        ) && let (serde_json::Value::Array(mut all), serde_json::Value::Array(extra)) =
            (objects, unknown)
        {
            all.extend(extra);
            value["objects"] = serde_json::Value::Array(all);
        }
        Ok(serde_json::to_string_pretty(&value)?)
    }

    /// Checks everything a file must satisfy: supported version, finite non-negative geometry.
    ///
    /// # Errors
    /// Returns the first problem found.
    pub fn validate(&self) -> Result<(), ValidationError> {
        if self.format_version > DOCUMENT_FORMAT_VERSION {
            return Err(ValidationError::UnsupportedVersion {
                found: self.format_version,
                supported: DOCUMENT_FORMAT_VERSION,
            });
        }
        if self.crop.is_some_and(|c| !c.is_valid()) {
            return Err(ValidationError::BadCrop);
        }
        let count = self.objects.len() + self.unknown_objects.len();
        if count > MAX_OBJECTS {
            return Err(ValidationError::TooManyObjects(count));
        }
        if let Some(o) = self.objects.iter().find(|o| !o.is_valid()) {
            return Err(ValidationError::BadGeometry(o.id));
        }
        let s = self.metadata.scale_factor;
        if !(s.is_finite() && s > 0.0) {
            return Err(ValidationError::BadScale(s));
        }
        if !self.frame_is_valid() {
            return Err(ValidationError::BadEffects);
        }
        Ok(())
    }

    /// True when the effects and output scale are within their limits: an upscale, or any
    /// effect, may not take the whole canvas's export past [`effects::MAX_OUTPUT_SIDE`] or
    /// [`effects::MAX_OUTPUT_PIXELS`] (checked against the canvas, so no crop can make it
    /// invalid later). Plain captures larger than that stay valid; they only cannot have
    /// effects or be scaled up.
    pub fn frame_is_valid(&self) -> bool {
        let s = self.scale.unwrap_or(1.0);
        if !(self.effects.is_valid() && effects::valid_scale(s)) {
            return false;
        }
        if s <= 1.0 && self.effects.is_none() {
            return true;
        }
        let [top, right, bottom, left] = self.effects.margins();
        effects::output_fits(
            u64::from(effects::scaled(self.canvas.width, s)) + u64::from(left) + u64::from(right),
            u64::from(effects::scaled(self.canvas.height, s)) + u64::from(top) + u64::from(bottom),
        )
    }
}

fn is_known_type(value: &serde_json::Value) -> bool {
    value
        .get("type")
        .and_then(serde_json::Value::as_str)
        .is_some_and(ObjectKind::is_known_type)
}

/// Errors from reading or writing `document.json`.
#[derive(Debug, thiserror::Error)]
pub enum DocumentError {
    #[error("invalid document JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Invalid(#[from] ValidationError),
}

impl Document {
    pub fn new(canvas: Size) -> Self {
        Self {
            format_version: DOCUMENT_FORMAT_VERSION,
            id: Some(DocumentId::new()),
            canvas,
            crop: None,
            objects: Vec::new(),
            effects: Effects::default(),
            scale: None,
            unknown_objects: Vec::new(),
            metadata: Metadata::default(),
        }
    }

    /// The visible area in whole pixels `(x, y, width, height)`: the visible rectangle
    /// rounded outwards and clipped to the canvas.
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    pub fn visible_pixels(&self) -> (u32, u32, u32, u32) {
        let r = self.visible_rect();
        let (cw, ch) = (self.canvas.width as f32, self.canvas.height as f32);
        let x0 = r.x.floor().clamp(0.0, cw);
        let y0 = r.y.floor().clamp(0.0, ch);
        let x1 = r.right().ceil().clamp(0.0, cw);
        let y1 = r.bottom().ceil().clamp(0.0, ch);
        (x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32)
    }

    /// The visible area's size after the output [`scale`](Self::scale).
    pub fn scaled_size(&self) -> Size {
        let (_, _, w, h) = self.visible_pixels();
        match self.scale {
            Some(s) if (s - 1.0).abs() > f32::EPSILON => {
                Size::new(effects::scaled(w, s), effects::scaled(h, s))
            }
            _ => Size::new(w, h),
        }
    }

    /// The size of the exported image: the scaled visible area plus the effects' margins.
    pub fn output_size(&self) -> Size {
        let size = self.scaled_size();
        let [top, right, bottom, left] = self.effects.margins();
        Size::new(
            size.width.saturating_add(left).saturating_add(right),
            size.height.saturating_add(top).saturating_add(bottom),
        )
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
    fn inserts_past_the_cap_are_refused_and_the_document_still_saves() {
        use crate::command::{Command, CommandError};
        let mut d = Document::new(Size::new(100, 50));
        let obj = |_: usize| {
            Object::new(ObjectKind::Highlight {
                rect: Rect::new(0.0, 0.0, 5.0, 5.0),
            })
        };
        d.objects = (0..MAX_OBJECTS - 1).map(obj).collect();
        let insert = |o| Command::Insert {
            index: usize::MAX,
            object: o,
        };
        insert(obj(0))
            .apply(&mut d)
            .expect("the 5,000th is accepted");
        assert_eq!(d.objects.len(), MAX_OBJECTS);
        assert_eq!(
            insert(obj(1)).apply(&mut d),
            Err(CommandError::TooManyObjects)
        );
        let batch = Command::Batch(vec![insert(obj(2))]);
        assert_eq!(batch.apply(&mut d), Err(CommandError::TooManyObjects));
        assert_eq!(d.objects.len(), MAX_OBJECTS);
        assert_eq!(d.validate(), Ok(()));
        assert!(d.to_json().is_ok());
        // Removing one makes room again; a batch that overflows part-way rolls back.
        let id = d.objects[0].id;
        Command::Remove { id }.apply(&mut d).unwrap();
        let two = Command::Batch(vec![insert(obj(3)), insert(obj(4))]);
        assert_eq!(two.apply(&mut d), Err(CommandError::TooManyObjects));
        assert_eq!(d.objects.len(), MAX_OBJECTS - 1);
    }

    #[test]
    fn object_count_is_capped() {
        let mut d = Document::new(Size::new(100, 50));
        let o = Object::new(ObjectKind::Highlight {
            rect: Rect::new(0.0, 0.0, 5.0, 5.0),
        });
        d.objects = vec![o; MAX_OBJECTS];
        assert_eq!(d.validate(), Ok(()));
        d.objects.push(d.objects[0].clone());
        assert_eq!(
            d.validate(),
            Err(ValidationError::TooManyObjects(MAX_OBJECTS + 1))
        );
        assert!(d.to_json().is_err());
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
    fn metadata_defaults_to_unit_scale() {
        assert!((Metadata::default().scale_factor - 1.0).abs() < f32::EPSILON);
        let m: Metadata = serde_json::from_str("{}").unwrap();
        assert!((m.scale_factor - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn metadata_is_not_in_document_json() {
        let mut d = doc();
        d.metadata.app_name = "Edge".into();
        assert!(!d.to_json().unwrap().contains("Edge"));
    }

    #[test]
    fn unknown_object_types_survive_a_round_trip() {
        let json = r#"{"formatVersion":1,"canvas":{"width":10,"height":10},"objects":[
            {"id":"6f1c0a52-9a0e-4d34-9a51-2f6a8f0f2a11","type":"hologram","glow":3},
            {"id":"6f1c0a52-9a0e-4d34-9a51-2f6a8f0f2a12","type":"highlight","rect":{"x":0,"y":0,"width":5,"height":5}}]}"#;
        let d = Document::from_json(json).unwrap();
        assert_eq!(d.objects.len(), 1);
        assert_eq!(d.unknown_objects.len(), 1);
        let out = d.to_json().unwrap();
        assert!(out.contains("hologram") && !out.contains("unknownObjects"));
        assert_eq!(Document::from_json(&out).unwrap(), d);
    }

    #[test]
    fn malformed_known_object_is_an_error() {
        let json = r#"{"canvas":{"width":10,"height":10},"objects":[{"id":"6f1c0a52-9a0e-4d34-9a51-2f6a8f0f2a11","type":"highlight"}]}"#;
        assert!(matches!(
            Document::from_json(json),
            Err(DocumentError::Json(_))
        ));
    }

    #[test]
    fn newer_major_version_is_rejected() {
        let json = r#"{"formatVersion":2,"canvas":{"width":10,"height":10}}"#;
        assert!(matches!(
            Document::from_json(json),
            Err(DocumentError::Invalid(
                ValidationError::UnsupportedVersion { found: 2, .. }
            ))
        ));
    }

    #[test]
    fn non_finite_geometry_cannot_be_saved() {
        let mut d = doc();
        d.objects.push(Object::new(ObjectKind::Arrow {
            start: Point::new(f32::NAN, 0.0),
            end: Point::new(1.0, 1.0),
            control: None,
        }));
        assert!(matches!(
            d.to_json(),
            Err(DocumentError::Invalid(ValidationError::BadGeometry(_)))
        ));
        let mut d = doc();
        d.crop = Some(Rect {
            x: 0.0,
            y: 0.0,
            width: -1.0,
            height: 1.0,
        });
        assert!(matches!(
            d.to_json(),
            Err(DocumentError::Invalid(ValidationError::BadCrop))
        ));
    }

    #[test]
    fn documents_have_their_own_identity() {
        let a = Document::new(Size::new(10, 10));
        let b = Document::new(Size::new(10, 10));
        assert!(a.id.is_some() && a.id != b.id);
        assert!(a.same_identity(&a.clone()) && !a.same_identity(&b));
        let back = Document::from_json(&a.to_json().unwrap()).unwrap();
        assert!(back.same_identity(&a));
        // A file from before ids existed matches nothing, not even itself.
        let old = Document::from_json(r#"{"canvas":{"width":10,"height":10}}"#).unwrap();
        assert!(old.id.is_none() && !old.same_identity(&old.clone()));
        assert!(!old.to_json().unwrap().contains("\"id\""));
    }

    #[test]
    fn effects_and_scale_round_trip_and_are_checked() {
        let mut d = doc();
        assert!(!d.to_json().unwrap().contains("effects"));
        d.scale = Some(0.5);
        d.effects.border = Some(Border {
            width: 3,
            color: Color::BLACK,
        });
        let back = Document::from_json(&d.to_json().unwrap()).unwrap();
        assert_eq!(back, d);
        assert_eq!(d.scaled_size(), Size::new(50, 25));
        assert_eq!(d.output_size(), Size::new(56, 31));
        // Old files without the fields read as no effects.
        let old = Document::from_json(r#"{"canvas":{"width":10,"height":10}}"#).unwrap();
        assert!(old.effects.is_none() && old.scale.is_none());
        for bad in [
            r#"{"canvas":{"width":10,"height":10},"scale":0}"#,
            r#"{"canvas":{"width":10000,"height":10000},"scale":8}"#,
            r##"{"canvas":{"width":10,"height":10},"effects":{"border":{"width":99999,"color":"#000000"}}}"##,
            r#"{"canvas":{"width":10,"height":10},"effects":{"shadow":{"blur":-1}}}"#,
        ] {
            assert!(Document::from_json(bad).is_err(), "{bad}");
        }
        // A large canvas without an upscale stays valid, but cannot take effects.
        let big = Document::from_json(r#"{"canvas":{"width":30000,"height":100},"scale":0.5}"#);
        assert!(big.is_ok());
        let plain = Document::from_json(r#"{"canvas":{"width":30000,"height":100}}"#);
        assert!(plain.is_ok());
        let framed = Document::from_json(
            r##"{"canvas":{"width":30000,"height":100},"effects":{"border":{"width":1,"color":"#000000"}}}"##,
        );
        assert!(framed.is_err());
    }

    #[test]
    fn visible_pixels_round_outwards() {
        let mut d = doc();
        d.crop = Some(Rect::new(1.5, 2.2, 10.0, 3.0));
        assert_eq!(d.visible_pixels(), (1, 2, 11, 4));
    }

    #[test]
    fn document_round_trips_through_json() {
        let d = doc();
        let json = d.to_json().unwrap();
        let back = Document::from_json(&json).unwrap();
        assert_eq!(back, d);
    }
}
