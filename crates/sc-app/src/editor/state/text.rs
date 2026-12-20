//! Typing into text boxes and callouts. Nothing is in the document until the edit is
//! committed; committing adds, updates or (when emptied) removes the object.

use sc_core::{Command, Object, ObjectId, ObjectKind, Point, Rect, Style, StyleSlot};
use sc_render::CALLOUT_PADDING;

use super::{EditorState, Measure};

/// Default width of a text box created with a click, in document pixels.
pub const DEFAULT_TEXT_WIDTH: f32 = 320.0;
/// Default width of a callout created with a click, in document pixels.
pub const DEFAULT_CALLOUT_WIDTH: f32 = 220.0;

/// A text box or callout being typed into.
#[derive(Debug, Clone, PartialEq)]
pub struct TextEdit {
    /// The object being edited, or the id a new one will get.
    pub id: ObjectId,
    pub is_new: bool,
    pub rect: Rect,
    pub text: String,
    pub style: Style,
    /// `Some` for a callout: where its tail points.
    pub tail: Option<Point>,
}

impl TextEdit {
    /// The style slot this edit's style belongs to.
    pub fn slot(&self) -> StyleSlot {
        if self.tail.is_some() {
            StyleSlot::Callout
        } else {
            StyleSlot::Text
        }
    }

    /// Padding between the box edge and the text, in document pixels.
    pub fn padding(&self) -> f32 {
        if self.tail.is_some() {
            CALLOUT_PADDING
        } else if self.style.fill.a > 0 {
            sc_render::TEXT_PADDING
        } else {
            0.0
        }
    }
}

/// The height a callout of `width` needs for `text`.
pub fn callout_height(measure: &Measure, style: &Style, text: &str, width: f32) -> f32 {
    let plain = Style {
        fill: sc_core::Color::TRANSPARENT,
        ..style.clone()
    };
    let (_, h) = measure(&plain, text, (width - 2.0 * CALLOUT_PADDING).max(1.0));
    h.max(style.font_size) + 2.0 * CALLOUT_PADDING
}

/// Where a new callout's tail points: below and left of the bubble.
pub fn default_tail(rect: Rect) -> Point {
    Point::new(rect.x - 30.0, rect.bottom() + 40.0)
}

/// `o` with a text box's or callout's height refitted to its text at its current width and
/// style.
pub fn fit_text(mut o: Object, measure: &Measure) -> Object {
    match &mut o.kind {
        ObjectKind::Text { rect, text } => {
            let (_, h) = measure(&o.style, text, rect.width);
            rect.height = h.max(o.style.font_size);
        }
        ObjectKind::Callout { rect, text, .. } => {
            rect.height = callout_height(measure, &o.style, text, rect.width);
        }
        _ => {}
    }
    o
}

impl EditorState {
    pub fn text_edit(&self) -> Option<&TextEdit> {
        self.text_edit.as_ref()
    }

    pub fn text_edit_mut(&mut self) -> Option<&mut TextEdit> {
        self.text_edit.as_mut()
    }

    /// Starts typing a new text box (`tail` `None`) or callout at `rect`.
    pub(super) fn begin_new_text(&mut self, rect: Rect, tail: Option<Point>) {
        // Refuse before any typing: at the cap the commit would be refused and the text lost.
        if self.at_object_cap() {
            self.notice_too_many();
            return;
        }
        let slot = if tail.is_some() {
            StyleSlot::Callout
        } else {
            StyleSlot::Text
        };
        let style = self.styles.get(slot).clone();
        let height = if tail.is_some() {
            callout_height(&self.measure, &style, "", rect.width).max(rect.height)
        } else {
            (self.measure)(&style, "", rect.width).1
        };
        self.selected = None;
        self.text_edit = Some(TextEdit {
            id: ObjectId::new(),
            is_new: true,
            rect: Rect::new(rect.x, rect.y, rect.width, height),
            text: String::new(),
            style,
            tail,
        });
    }

    /// Starts editing the text of an existing text box or callout.
    pub(super) fn begin_text_edit(&mut self, id: ObjectId) {
        let Some(o) = self.doc.object(id).filter(|o| !o.locked) else {
            return;
        };
        let (rect, text, tail) = match &o.kind {
            ObjectKind::Text { rect, text } => (*rect, text.clone(), None),
            ObjectKind::Callout { rect, text, tail } => (*rect, text.clone(), Some(*tail)),
            _ => return,
        };
        self.selected = None;
        self.text_edit = Some(TextEdit {
            id,
            is_new: false,
            rect,
            text,
            style: o.style.clone(),
            tail,
        });
    }

    /// Finishes the text edit: adds, updates or (when emptied) removes the object.
    pub fn commit_text(&mut self) {
        let Some(t) = self.text_edit.take() else {
            return;
        };
        let empty = t.text.trim().is_empty();
        let kind = match t.tail {
            Some(tail) => ObjectKind::Callout {
                rect: t.rect,
                text: t.text,
                tail,
            },
            None => ObjectKind::Text {
                rect: t.rect,
                text: t.text,
            },
        };
        let object = fit_text(
            Object {
                id: t.id,
                style: t.style,
                ..Object::new(kind)
            },
            &self.measure,
        );
        if t.is_new {
            if !empty
                && self.exec(
                    Command::Insert {
                        index: usize::MAX,
                        object,
                    },
                    false,
                )
            {
                self.selected = Some(t.id);
            }
        } else if empty {
            self.exec(Command::Remove { id: t.id }, false);
        } else if let Some(old) = self.doc.object(t.id) {
            let object = Object {
                hidden: old.hidden,
                locked: old.locked,
                rotation: old.rotation,
                ..object
            };
            if *old != object {
                self.exec(
                    Command::Replace {
                        objects: vec![object],
                    },
                    false,
                );
            }
            self.selected = Some(t.id);
        }
    }
}
