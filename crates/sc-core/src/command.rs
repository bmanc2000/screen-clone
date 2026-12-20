//! Edits to a [`Document`], each with an exact inverse, and the undo/redo [`History`].
//!
//! The editor never mutates a document directly: it builds a [`Command`] and hands it to
//! [`History::apply`]. [`Command::apply`] returns the command that undoes it, so undo and redo
//! are just "apply the stored inverse". Inverses restore whole objects rather than reversing
//! arithmetic, so undo is exact even with floating-point geometry.

use std::collections::BTreeSet;

use crate::Document;
use crate::effects::Effects;
use crate::geometry::Rect;
use crate::object::{Object, ObjectId};
use crate::style::Style;

/// One reversible edit.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// Inserts `object` at z-order `index` (clamped to the end).
    Insert { index: usize, object: Object },
    /// Removes the object with this id.
    Remove { id: ObjectId },
    /// Moves objects by `(dx, dy)` document pixels.
    Move {
        ids: Vec<ObjectId>,
        dx: f32,
        dy: f32,
    },
    /// Stretches an object's bounds onto `bounds`; see [`Object::with_bounds`].
    Resize { id: ObjectId, bounds: Rect },
    /// Sets the style of objects.
    Restyle { ids: Vec<ObjectId>, style: Style },
    /// Replaces objects by id with these versions: any other change to existing objects
    /// (text, endpoints, visibility).
    Replace { objects: Vec<Object> },
    /// Moves an object to z-order `index` (clamped), 0 being the back.
    Reorder { id: ObjectId, index: usize },
    /// Sets or clears the document's crop.
    Crop { rect: Option<Rect> },
    /// Sets the document's effects and output scale ("Image size").
    Frame {
        effects: Effects,
        scale: Option<f32>,
    },
    /// Several commands applied in order, undone in reverse, as one step.
    Batch(Vec<Command>),
}

/// Why a command could not be applied. The document is unchanged when one is returned.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum CommandError {
    #[error("no object with id {0:?}")]
    NotFound(ObjectId),
    #[error("an object with id {0:?} already exists")]
    DuplicateId(ObjectId),
    #[error("the edit would give object {0:?} non-finite or negative geometry")]
    BadGeometry(ObjectId),
    #[error("the crop rectangle has a non-finite or negative value")]
    BadCrop,
    #[error("an effect or the image size is out of range")]
    BadEffects,
    #[error(
        "the document is full: at most {} objects are supported",
        crate::MAX_OBJECTS
    )]
    TooManyObjects,
}

fn index_of(doc: &Document, id: ObjectId) -> Result<usize, CommandError> {
    doc.objects
        .iter()
        .position(|o| o.id == id)
        .ok_or(CommandError::NotFound(id))
}

/// Swaps each object in `new` into the document and returns the versions it replaced.
/// Checks everything first, so on error nothing has changed.
fn replace_all(doc: &mut Document, new: Vec<Object>) -> Result<Vec<Object>, CommandError> {
    let mut slots = Vec::with_capacity(new.len());
    let mut seen = BTreeSet::new();
    for o in &new {
        if !seen.insert(o.id.0) {
            return Err(CommandError::DuplicateId(o.id));
        }
        if !o.is_valid() {
            return Err(CommandError::BadGeometry(o.id));
        }
        slots.push(index_of(doc, o.id)?);
    }
    Ok(slots
        .into_iter()
        .zip(new)
        .map(|(i, o)| std::mem::replace(&mut doc.objects[i], o))
        .collect())
}

/// The current versions of `ids`, each passed through `f`.
fn mapped(
    doc: &Document,
    ids: &[ObjectId],
    f: impl Fn(&Object) -> Object,
) -> Result<Vec<Object>, CommandError> {
    ids.iter()
        .map(|id| doc.object(*id).map(&f).ok_or(CommandError::NotFound(*id)))
        .collect()
}

impl Command {
    /// Applies the command and returns the command that undoes it.
    ///
    /// # Errors
    /// Fails, leaving `doc` unchanged, when an id is missing or duplicated or the result would
    /// have invalid geometry.
    ///
    /// # Panics
    /// Only if a batch's rollback fails, which would mean an inverse command is wrong (a bug).
    pub fn apply(&self, doc: &mut Document) -> Result<Command, CommandError> {
        match self {
            Command::Insert { index, object } => {
                if doc.object(object.id).is_some() {
                    return Err(CommandError::DuplicateId(object.id));
                }
                if !object.is_valid() {
                    return Err(CommandError::BadGeometry(object.id));
                }
                if doc.objects.len() + doc.unknown_objects.len() >= crate::MAX_OBJECTS {
                    return Err(CommandError::TooManyObjects);
                }
                let i = (*index).min(doc.objects.len());
                doc.objects.insert(i, object.clone());
                Ok(Command::Remove { id: object.id })
            }
            Command::Remove { id } => {
                let i = index_of(doc, *id)?;
                let object = doc.objects.remove(i);
                Ok(Command::Insert { index: i, object })
            }
            Command::Move { ids, dx, dy } => {
                let new = mapped(doc, ids, |o| o.translated(*dx, *dy))?;
                Ok(Command::Replace {
                    objects: replace_all(doc, new)?,
                })
            }
            Command::Resize { id, bounds } => {
                let new = mapped(doc, &[*id], |o| o.with_bounds(*bounds))?;
                Ok(Command::Replace {
                    objects: replace_all(doc, new)?,
                })
            }
            Command::Restyle { ids, style } => {
                let new = mapped(doc, ids, |o| Object {
                    style: style.clone(),
                    ..o.clone()
                })?;
                Ok(Command::Replace {
                    objects: replace_all(doc, new)?,
                })
            }
            Command::Replace { objects } => Ok(Command::Replace {
                objects: replace_all(doc, objects.clone())?,
            }),
            Command::Reorder { id, index } => {
                let from = index_of(doc, *id)?;
                let object = doc.objects.remove(from);
                let to = (*index).min(doc.objects.len());
                doc.objects.insert(to, object);
                Ok(Command::Reorder {
                    id: *id,
                    index: from,
                })
            }
            Command::Crop { rect } => {
                if rect.is_some_and(|r| !r.is_valid()) {
                    return Err(CommandError::BadCrop);
                }
                let old = std::mem::replace(&mut doc.crop, *rect);
                Ok(Command::Crop { rect: old })
            }
            Command::Frame { effects, scale } => {
                let old = (doc.effects, doc.scale);
                doc.effects = *effects;
                doc.scale = *scale;
                if !doc.frame_is_valid() {
                    (doc.effects, doc.scale) = old;
                    return Err(CommandError::BadEffects);
                }
                Ok(Command::Frame {
                    effects: old.0,
                    scale: old.1,
                })
            }
            Command::Batch(commands) => {
                let mut undo = Vec::with_capacity(commands.len());
                for c in commands {
                    match c.apply(doc) {
                        Ok(inverse) => undo.push(inverse),
                        Err(e) => {
                            // Roll back what already ran so the document is unchanged.
                            for inverse in undo.iter().rev() {
                                inverse
                                    .apply(doc)
                                    .expect("an inverse applies to the state it came from");
                            }
                            return Err(e);
                        }
                    }
                }
                undo.reverse();
                Ok(Command::Batch(undo))
            }
        }
    }

    /// The objects this command changes in place, when it only changes existing objects
    /// (move, resize, restyle, replace). Consecutive such commands on the same objects can be
    /// merged into one undo step; see [`History::apply_merging`].
    fn merge_key(&self) -> Option<BTreeSet<uuid::Uuid>> {
        let ids: Vec<ObjectId> = match self {
            Command::Move { ids, .. } | Command::Restyle { ids, .. } => ids.clone(),
            Command::Resize { id, .. } => vec![*id],
            Command::Replace { objects } => objects.iter().map(|o| o.id).collect(),
            _ => return None,
        };
        Some(ids.into_iter().map(|i| i.0).collect())
    }

    /// What a later in-place edit must touch to fold into this command's undo step: its own
    /// merge key, or for an insert, the inserted object (so drawing a shape is one step).
    fn merge_target(&self) -> Option<BTreeSet<uuid::Uuid>> {
        match self {
            Command::Insert { object, .. } => Some(BTreeSet::from([object.id.0])),
            _ => self.merge_key(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Entry {
    redo: Command,
    undo: Command,
    /// Still open for [`History::apply_merging`] to fold more edits into.
    open: bool,
}

/// Undo and redo stacks with a cap on the number of undo steps.
#[derive(Debug, Clone, PartialEq)]
pub struct History {
    done: Vec<Entry>,
    undone: Vec<Entry>,
    cap: usize,
}

impl Default for History {
    fn default() -> Self {
        Self::new(Self::DEFAULT_CAP)
    }
}

impl History {
    /// Undo steps kept by [`History::default`].
    pub const DEFAULT_CAP: usize = 500;

    /// An empty history keeping at most `cap` undo steps (at least one).
    pub fn new(cap: usize) -> Self {
        Self {
            done: Vec::new(),
            undone: Vec::new(),
            cap: cap.max(1),
        }
    }

    /// Applies `cmd` as a new undo step and clears the redo stack.
    ///
    /// # Errors
    /// Passes on [`Command::apply`]'s error; the document and history are then unchanged.
    pub fn apply(&mut self, doc: &mut Document, cmd: Command) -> Result<(), CommandError> {
        self.seal();
        self.push(doc, cmd, false)
    }

    /// Like [`apply`](Self::apply), but while a gesture is in progress (a drag, a slider)
    /// consecutive edits of the same objects collapse into one undo step, and edits of an object
    /// just inserted this way fold into its insert. Call
    /// [`seal`](Self::seal) when the gesture ends.
    ///
    /// # Errors
    /// Passes on [`Command::apply`]'s error; the document and history are then unchanged.
    ///
    /// # Panics
    /// Only if a merged insert's object vanished, which the merge check rules out.
    pub fn apply_merging(&mut self, doc: &mut Document, cmd: Command) -> Result<(), CommandError> {
        // Effect slider drags fold into one step too; redo lands on the latest values.
        if matches!(cmd, Command::Frame { .. })
            && let Some(e) = self.done.last_mut()
            && e.open
            && matches!(e.redo, Command::Frame { .. })
        {
            cmd.apply(doc)?;
            self.undone.clear();
            e.redo = cmd;
            return Ok(());
        }
        let key = cmd.merge_key();
        let mergeable = key.as_ref().is_some_and(|k| {
            self.done
                .last()
                .is_some_and(|e| e.open && e.redo.merge_target().as_ref() == Some(k))
        });
        if !mergeable {
            self.seal();
            return self.push(doc, cmd, true);
        }
        cmd.apply(doc)?;
        self.undone.clear();
        let entry = self.done.last_mut().expect("checked above");
        // Redo must land on the final state, so record the objects as they are now.
        let ids = key.expect("checked above");
        let current: Vec<Object> = doc
            .objects
            .iter()
            .filter(|o| ids.contains(&o.id.0))
            .cloned()
            .collect();
        entry.redo = match &entry.redo {
            // A shape being drawn: the insert itself now carries the finished object.
            Command::Insert { index, .. } => Command::Insert {
                index: *index,
                object: current
                    .into_iter()
                    .next()
                    .expect("the inserted object exists"),
            },
            _ => Command::Replace { objects: current },
        };
        Ok(())
    }

    fn push(&mut self, doc: &mut Document, cmd: Command, open: bool) -> Result<(), CommandError> {
        let undo = cmd.apply(doc)?;
        self.undone.clear();
        self.done.push(Entry {
            redo: cmd,
            undo,
            open,
        });
        if self.done.len() > self.cap {
            self.done.remove(0);
        }
        Ok(())
    }

    /// Ends the current gesture: the next edit starts a new undo step.
    pub fn seal(&mut self) {
        if let Some(e) = self.done.last_mut() {
            e.open = false;
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.done.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.undone.is_empty()
    }

    /// Undoes the last step. Returns false when there is nothing to undo.
    ///
    /// # Panics
    /// If the document was changed outside this history so the stored inverse no longer
    /// applies; that is a bug in the caller.
    pub fn undo(&mut self, doc: &mut Document) -> bool {
        let Some(mut e) = self.done.pop() else {
            return false;
        };
        e.open = false;
        e.undo
            .apply(doc)
            .expect("undo applies to the state its command produced");
        self.undone.push(e);
        true
    }

    /// Redoes the last undone step. Returns false when there is nothing to redo.
    ///
    /// # Panics
    /// As for [`undo`](Self::undo).
    pub fn redo(&mut self, doc: &mut Document) -> bool {
        let Some(e) = self.undone.pop() else {
            return false;
        };
        e.redo
            .apply(doc)
            .expect("redo applies to the state its undo produced");
        self.done.push(e);
        true
    }

    /// Number of steps that can be undone.
    pub fn undo_len(&self) -> usize {
        self.done.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::{Point, Size};
    use crate::object::{ObjectKind, ShapeKind};
    use crate::style::Color;
    use proptest::prelude::*;

    fn rect_obj(x: f32) -> Object {
        Object::new(ObjectKind::Shape {
            rect: Rect::new(x, 0.0, 10.0, 10.0),
            shape: ShapeKind::Rectangle,
        })
    }

    fn doc_with(n: usize) -> Document {
        let mut d = Document::new(Size::new(200, 100));
        #[allow(clippy::cast_precision_loss)]
        d.objects.extend((0..n).map(|i| rect_obj(i as f32 * 20.0)));
        d
    }

    fn round_trip(cmd: &Command, doc: &Document) -> Document {
        let mut d = doc.clone();
        let undo = cmd.apply(&mut d).unwrap();
        let after = d.clone();
        let redo = undo.apply(&mut d).unwrap();
        assert_eq!(&d, doc, "undo restores");
        redo.apply(&mut d).unwrap();
        assert_eq!(d, after, "redo re-applies");
        after
    }

    #[test]
    fn insert_and_remove() {
        let d = doc_with(2);
        let o = rect_obj(99.0);
        let after = round_trip(
            &Command::Insert {
                index: 1,
                object: o.clone(),
            },
            &d,
        );
        assert_eq!(after.objects[1], o);
        let after = round_trip(
            &Command::Remove {
                id: d.objects[0].id,
            },
            &d,
        );
        assert_eq!(after.objects.len(), 1);
    }

    #[test]
    fn insert_index_is_clamped() {
        let d = doc_with(1);
        let o = rect_obj(5.0);
        let after = round_trip(
            &Command::Insert {
                index: 99,
                object: o.clone(),
            },
            &d,
        );
        assert_eq!(after.objects.last(), Some(&o));
    }

    #[test]
    fn move_resize_restyle() {
        let d = doc_with(2);
        let id = d.objects[1].id;
        let after = round_trip(
            &Command::Move {
                ids: vec![id],
                dx: 1.5,
                dy: -2.0,
            },
            &d,
        );
        assert_eq!(
            after.object(id).unwrap().bounds(),
            Rect::new(21.5, -2.0, 10.0, 10.0)
        );
        let target = Rect::new(0.0, 0.0, 50.0, 40.0);
        let after = round_trip(&Command::Resize { id, bounds: target }, &d);
        assert_eq!(after.object(id).unwrap().bounds(), target);
        let style = Style {
            stroke: Color::BLACK,
            ..Style::default()
        };
        let after = round_trip(
            &Command::Restyle {
                ids: vec![id],
                style: style.clone(),
            },
            &d,
        );
        assert_eq!(after.object(id).unwrap().style, style);
    }

    #[test]
    fn frame_sets_effects_and_scale_and_merges() {
        let mut doc = doc_with(1);
        let original = doc.clone();
        let mut h = History::default();
        let fx = |w| Effects {
            border: Some(crate::Border {
                width: w,
                color: crate::Color::BLACK,
            }),
            ..Effects::default()
        };
        for w in 1..5 {
            h.apply_merging(
                &mut doc,
                Command::Frame {
                    effects: fx(w),
                    scale: Some(0.5),
                },
            )
            .unwrap();
        }
        h.seal();
        assert_eq!(doc.effects, fx(4));
        assert_eq!(h.undo_len(), 1);
        h.undo(&mut doc);
        assert_eq!(doc, original);
        h.redo(&mut doc);
        assert_eq!((doc.effects, doc.scale), (fx(4), Some(0.5)));
        let before = doc.clone();
        assert_eq!(
            Command::Frame {
                effects: fx(10_000),
                scale: None
            }
            .apply(&mut doc),
            Err(CommandError::BadEffects)
        );
        assert_eq!(doc, before);
    }

    #[test]
    fn reorder_and_crop() {
        let d = doc_with(3);
        let id = d.objects[0].id;
        let after = round_trip(&Command::Reorder { id, index: 2 }, &d);
        assert_eq!(after.objects[2].id, id);
        let after = round_trip(
            &Command::Crop {
                rect: Some(Rect::new(1.0, 1.0, 5.0, 5.0)),
            },
            &d,
        );
        assert_eq!(after.crop, Some(Rect::new(1.0, 1.0, 5.0, 5.0)));
    }

    #[test]
    fn errors_leave_the_document_unchanged() {
        let d = doc_with(2);
        let mut e = d.clone();
        let missing = ObjectId::new();
        assert_eq!(
            Command::Remove { id: missing }.apply(&mut e),
            Err(CommandError::NotFound(missing))
        );
        let dup = d.objects[0].clone();
        assert_eq!(
            Command::Insert {
                index: 0,
                object: dup.clone()
            }
            .apply(&mut e),
            Err(CommandError::DuplicateId(dup.id))
        );
        let mut bad = d.objects[0].clone();
        bad.rotation = f32::NAN;
        assert!(
            Command::Replace { objects: vec![bad] }
                .apply(&mut e)
                .is_err()
        );
        // A batch whose second step fails rolls back its first.
        let batch = Command::Batch(vec![
            Command::Remove {
                id: d.objects[0].id,
            },
            Command::Remove { id: missing },
        ]);
        assert!(batch.apply(&mut e).is_err());
        assert!(
            Command::Crop {
                rect: Some(Rect {
                    x: 0.0,
                    y: 0.0,
                    width: -1.0,
                    height: 0.0
                })
            }
            .apply(&mut e)
            .is_err()
        );
        assert_eq!(e, d);
    }

    #[test]
    fn history_undo_redo_and_redo_is_cleared_by_new_edits() {
        let mut d = doc_with(1);
        let orig = d.clone();
        let mut h = History::default();
        let id = d.objects[0].id;
        h.apply(&mut d, Command::Remove { id }).unwrap();
        assert!(h.can_undo() && !h.can_redo());
        assert!(h.undo(&mut d));
        assert_eq!(d, orig);
        assert!(h.can_redo());
        h.apply(&mut d, Command::Crop { rect: None }).unwrap();
        assert!(!h.can_redo());
        assert!(!h.redo(&mut d));
    }

    #[test]
    fn history_cap_drops_the_oldest_steps() {
        let mut d = doc_with(1);
        let id = d.objects[0].id;
        let mut h = History::new(3);
        for _ in 0..5 {
            h.apply(
                &mut d,
                Command::Move {
                    ids: vec![id],
                    dx: 1.0,
                    dy: 0.0,
                },
            )
            .unwrap();
        }
        assert_eq!(h.undo_len(), 3);
        while h.undo(&mut d) {}
        assert_eq!(d.objects[0].bounds().x, 2.0);
    }

    #[test]
    fn merging_collapses_a_gesture_into_one_step() {
        let mut d = doc_with(2);
        let orig = d.clone();
        let id = d.objects[0].id;
        let mut h = History::default();
        for _ in 0..10 {
            h.apply_merging(
                &mut d,
                Command::Move {
                    ids: vec![id],
                    dx: 1.0,
                    dy: 1.0,
                },
            )
            .unwrap();
        }
        let moved = d.clone();
        h.seal();
        h.apply_merging(
            &mut d,
            Command::Move {
                ids: vec![id],
                dx: 1.0,
                dy: 0.0,
            },
        )
        .unwrap();
        assert_eq!(h.undo_len(), 2);
        h.undo(&mut d);
        assert_eq!(d, moved);
        h.undo(&mut d);
        assert_eq!(d, orig);
        h.redo(&mut d);
        assert_eq!(d, moved, "redo lands on the end of the merged gesture");
    }

    #[test]
    fn drawing_a_shape_is_one_step() {
        let mut d = doc_with(1);
        let orig = d.clone();
        let mut h = History::default();
        let o = rect_obj(50.0);
        h.apply_merging(
            &mut d,
            Command::Insert {
                index: 9,
                object: o.clone(),
            },
        )
        .unwrap();
        for w in [20.0, 30.0, 40.0] {
            h.apply_merging(
                &mut d,
                Command::Resize {
                    id: o.id,
                    bounds: Rect::new(50.0, 0.0, w, w),
                },
            )
            .unwrap();
        }
        h.seal();
        let drawn = d.clone();
        assert_eq!(h.undo_len(), 1);
        h.undo(&mut d);
        assert_eq!(d, orig);
        h.redo(&mut d);
        assert_eq!(d, drawn);
    }

    #[test]
    fn merging_does_not_mix_different_objects_or_kinds() {
        let mut d = doc_with(2);
        let (a, b) = (d.objects[0].id, d.objects[1].id);
        let mut h = History::default();
        let mv = |id| Command::Move {
            ids: vec![id],
            dx: 1.0,
            dy: 0.0,
        };
        h.apply_merging(&mut d, mv(a)).unwrap();
        h.apply_merging(&mut d, mv(b)).unwrap();
        h.apply_merging(&mut d, Command::Crop { rect: None })
            .unwrap();
        h.apply_merging(&mut d, Command::Crop { rect: None })
            .unwrap();
        assert_eq!(h.undo_len(), 4);
    }

    fn arb_object() -> impl Strategy<Value = Object> {
        (
            0f32..150.0,
            0f32..80.0,
            0f32..50.0,
            0f32..50.0,
            any::<bool>(),
            any::<bool>(),
        )
            .prop_map(|(x, y, w, h, arrow, hidden)| {
                let mut o = if arrow {
                    Object::new(ObjectKind::Arrow {
                        start: Point::new(x, y),
                        end: Point::new(x + w, y + h),
                        control: hidden.then_some(Point::new(x, y + h)),
                    })
                } else {
                    Object::new(ObjectKind::Shape {
                        rect: Rect::new(x, y, w, h),
                        shape: ShapeKind::Ellipse,
                    })
                };
                o.hidden = hidden;
                o
            })
    }

    /// A command described by indices into the document's objects at the time it is applied,
    /// so most generated commands hit real objects.
    #[derive(Debug, Clone)]
    enum Op {
        Insert(usize, Object),
        Remove(usize),
        Move(usize, f32, f32),
        Resize(usize, Rect),
        Restyle(usize, f32, u8),
        Hide(usize),
        Reorder(usize, usize),
        Crop(Option<Rect>),
        Batch(usize, usize),
        Missing,
    }

    fn arb_rect() -> impl Strategy<Value = Rect> {
        (-50f32..200.0, -50f32..200.0, 0f32..100.0, 0f32..100.0)
            .prop_map(|(x, y, w, h)| Rect::new(x, y, w, h))
    }

    fn arb_op() -> impl Strategy<Value = Op> {
        prop_oneof![
            (0usize..10, arb_object()).prop_map(|(i, o)| Op::Insert(i, o)),
            (0usize..10).prop_map(Op::Remove),
            (0usize..10, -30f32..30.0, -30f32..30.0).prop_map(|(i, x, y)| Op::Move(i, x, y)),
            (0usize..10, arb_rect()).prop_map(|(i, r)| Op::Resize(i, r)),
            (0usize..10, 0f32..20.0, any::<u8>()).prop_map(|(i, w, c)| Op::Restyle(i, w, c)),
            (0usize..10).prop_map(Op::Hide),
            (0usize..10, 0usize..10).prop_map(|(i, j)| Op::Reorder(i, j)),
            proptest::option::of(arb_rect()).prop_map(Op::Crop),
            (0usize..10, 0usize..10).prop_map(|(i, j)| Op::Batch(i, j)),
            Just(Op::Missing),
        ]
    }

    fn to_command(op: &Op, doc: &Document) -> Command {
        let pick = |i: usize| {
            if doc.objects.is_empty() {
                ObjectId::new()
            } else {
                doc.objects[i % doc.objects.len()].id
            }
        };
        match op {
            Op::Insert(i, o) => Command::Insert {
                index: *i,
                object: Object {
                    id: ObjectId::new(),
                    ..o.clone()
                },
            },
            Op::Remove(i) => Command::Remove { id: pick(*i) },
            Op::Move(i, dx, dy) => Command::Move {
                ids: vec![pick(*i)],
                dx: *dx,
                dy: *dy,
            },
            Op::Resize(i, r) => Command::Resize {
                id: pick(*i),
                bounds: *r,
            },
            Op::Restyle(i, w, c) => Command::Restyle {
                ids: vec![pick(*i)],
                style: Style {
                    stroke_width: *w,
                    stroke: Color::rgb(*c, 0, 255 - *c),
                    ..Style::default()
                },
            },
            Op::Hide(i) => {
                let id = pick(*i);
                match doc.object(id) {
                    Some(o) => Command::Replace {
                        objects: vec![Object {
                            hidden: !o.hidden,
                            ..o.clone()
                        }],
                    },
                    None => Command::Remove { id },
                }
            }
            Op::Reorder(i, j) => Command::Reorder {
                id: pick(*i),
                index: *j,
            },
            Op::Crop(r) => Command::Crop { rect: *r },
            Op::Batch(i, j) => Command::Batch(vec![
                Command::Move {
                    ids: vec![pick(*i)],
                    dx: 3.0,
                    dy: 0.0,
                },
                Command::Remove { id: pick(*j) },
            ]),
            Op::Missing => Command::Remove {
                id: ObjectId::new(),
            },
        }
    }

    proptest! {
        #[test]
        fn any_edits_then_undo_all_restores_the_document(
            objects in proptest::collection::vec(arb_object(), 0..6),
            ops in proptest::collection::vec((arb_op(), any::<bool>()), 0..40),
        ) {
            let mut doc = Document::new(Size::new(200, 100));
            doc.objects = objects;
            let original = doc.clone();
            let mut h = History::new(1000);
            for (op, merge) in &ops {
                let cmd = to_command(op, &doc);
                let before = doc.clone();
                let result = if *merge { h.apply_merging(&mut doc, cmd) } else { h.apply(&mut doc, cmd) };
                if result.is_err() {
                    prop_assert_eq!(&doc, &before, "a failed command changes nothing");
                }
            }
            let edited = doc.clone();
            while h.undo(&mut doc) {}
            prop_assert_eq!(&doc, &original);
            while h.redo(&mut doc) {}
            prop_assert_eq!(&doc, &edited);
        }
    }
}
