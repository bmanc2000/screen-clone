//! Editor logic with no UI types: tools, selection, gestures and text editing, all expressed
//! as [`Command`]s on the document so every change is undoable. Coordinates are document
//! (base-image) pixels.

use std::sync::Arc;

use sc_core::{
    Color, Command, Document, History, LineCap, Object, ObjectId, ObjectKind, Point, Rect,
    ShapeKind, Style,
};

mod handles;

pub use handles::{Handle, drag_handle, handles, hits};

/// Editing tools on the left rail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tool {
    #[default]
    Select,
    Arrow,
    Shape,
    Text,
    Crop,
}

impl Tool {
    pub const ALL: [Tool; 5] = [
        Tool::Select,
        Tool::Arrow,
        Tool::Shape,
        Tool::Text,
        Tool::Crop,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Tool::Select => "Select",
            Tool::Arrow => "Arrow",
            Tool::Shape => "Shape",
            Tool::Text => "Text",
            Tool::Crop => "Crop",
        }
    }

    /// The single-letter shortcut, as in the spec.
    pub fn shortcut(self) -> char {
        match self {
            Tool::Select => 'V',
            Tool::Arrow => 'A',
            Tool::Shape => 'R',
            Tool::Text => 'T',
            Tool::Crop => 'X',
        }
    }
}

/// Which remembered style a tool or object kind uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StyleSlot {
    Arrow,
    Shape,
    Text,
}

impl StyleSlot {
    pub fn of_tool(tool: Tool) -> Option<Self> {
        match tool {
            Tool::Arrow => Some(Self::Arrow),
            Tool::Shape => Some(Self::Shape),
            Tool::Text => Some(Self::Text),
            Tool::Select | Tool::Crop => None,
        }
    }

    pub fn of_kind(kind: &ObjectKind) -> Option<Self> {
        match kind {
            ObjectKind::Arrow { .. } | ObjectKind::Line { .. } => Some(Self::Arrow),
            ObjectKind::Shape { .. } => Some(Self::Shape),
            ObjectKind::Text { .. } | ObjectKind::Callout { .. } => Some(Self::Text),
            _ => None,
        }
    }
}

/// The last style used per tool, so new objects look like the previous one.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolStyles {
    pub arrow: Style,
    pub shape: Style,
    pub text: Style,
}

impl Default for ToolStyles {
    fn default() -> Self {
        Self {
            arrow: Style::default(),
            shape: Style {
                outline: None,
                end_cap: LineCap::None,
                ..Style::default()
            },
            text: Style {
                outline: None,
                end_cap: LineCap::None,
                font_size: 24.0,
                bold: true,
                ..Style::default()
            },
        }
    }
}

impl ToolStyles {
    pub fn get(&self, slot: StyleSlot) -> &Style {
        match slot {
            StyleSlot::Arrow => &self.arrow,
            StyleSlot::Shape => &self.shape,
            StyleSlot::Text => &self.text,
        }
    }

    pub fn get_mut(&mut self, slot: StyleSlot) -> &mut Style {
        match slot {
            StyleSlot::Arrow => &mut self.arrow,
            StyleSlot::Shape => &mut self.shape,
            StyleSlot::Text => &mut self.text,
        }
    }
}

/// A text box being typed into. Nothing is in the document until it is committed.
#[derive(Debug, Clone, PartialEq)]
pub struct TextEdit {
    /// The object being edited, or the id a new one will get.
    pub id: ObjectId,
    pub is_new: bool,
    pub rect: Rect,
    pub text: String,
    pub style: Style,
}

/// What the current pointer drag is doing.
#[derive(Debug, Clone, PartialEq)]
enum Gesture {
    /// Pressed with a drawing tool; the object appears once the pointer moves far enough.
    Draw {
        start: Point,
        id: Option<ObjectId>,
    },
    Move {
        id: ObjectId,
        last: Point,
    },
    Handle {
        handle: Handle,
        origin: Object,
    },
    Crop {
        start: Point,
    },
    /// Pressed on empty canvas with the select tool: nothing to do until release.
    Idle,
}

/// Default width of a text box created with a click, in document pixels.
pub const DEFAULT_TEXT_WIDTH: f32 = 320.0;
/// Pointer travel, in screen pixels, before a press with a drawing tool becomes a drag.
const DRAG_THRESHOLD_PX: f32 = 3.0;
/// How far from an object, in screen pixels, a click still hits it.
const HIT_PX: f32 = 4.0;
/// How far from a handle's centre, in screen pixels, a press still grabs it.
pub const HANDLE_GRAB_PX: f32 = 7.0;

/// Measures text: `(style, text, wrap width) -> (width, height)` in document pixels.
pub type Measure = Arc<dyn Fn(&Style, &str, f32) -> (f32, f32) + Send + Sync>;

/// Smallest crop, in document pixels per side.
pub const MIN_CROP: f32 = 4.0;

/// `o` with a text box's height refitted to its text at its current width and style.
fn fit_text(mut o: Object, measure: &Measure) -> Object {
    if let ObjectKind::Text { rect, text } = &mut o.kind {
        let (_, h) = measure(&o.style, text, rect.width);
        rect.height = h.max(o.style.font_size);
    }
    o
}

/// The editor's document and everything the tools need.
pub struct EditorState {
    doc: Document,
    history: History,
    tool: Tool,
    selected: Option<ObjectId>,
    pub styles: ToolStyles,
    pub shape_kind: ShapeKind,
    gesture: Option<Gesture>,
    text_edit: Option<TextEdit>,
    crop_draft: Option<Rect>,
    /// Bumped on every document change, so views know when to redraw.
    revision: u64,
    /// The document as last saved or exported; edits are what differs from it.
    saved: Document,
    measure: Measure,
}

impl std::fmt::Debug for EditorState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EditorState")
            .field("tool", &self.tool)
            .field("selected", &self.selected)
            .field("revision", &self.revision)
            .finish_non_exhaustive()
    }
}

impl EditorState {
    pub fn new(doc: Document, measure: Measure) -> Self {
        Self {
            saved: doc.clone(),
            measure,
            doc,
            history: History::default(),
            tool: Tool::default(),
            selected: None,
            styles: ToolStyles::default(),
            shape_kind: ShapeKind::Rectangle,
            gesture: None,
            text_edit: None,
            crop_draft: None,
            revision: 0,
        }
    }

    pub fn doc(&self) -> &Document {
        &self.doc
    }

    pub fn tool(&self) -> Tool {
        self.tool
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.history.can_redo()
    }

    /// True when the document differs from the last saved or exported version (or, before
    /// any save, from the capture as it was opened).
    pub fn is_edited(&self) -> bool {
        self.doc != self.saved
    }

    /// Records `doc` (a snapshot taken for a save that has now succeeded) as saved. The open
    /// document takes on the id it was written under (a save as a new capture gets a fresh
    /// one), so later saves go to that file as that document; that is not an edit.
    pub fn mark_saved(&mut self, doc: Document) {
        self.doc.id = doc.id;
        self.saved = doc;
    }

    /// The size text needs; see [`Measure`].
    pub fn measure(&self, style: &Style, text: &str, width: f32) -> (f32, f32) {
        (self.measure)(style, text, width)
    }

    /// The object a pointer gesture is changing right now, if any.
    pub fn active_object(&self) -> Option<ObjectId> {
        match &self.gesture {
            Some(Gesture::Draw { id, .. }) => *id,
            Some(Gesture::Move { id, .. }) => Some(*id),
            Some(Gesture::Handle { origin, .. }) => Some(origin.id),
            _ => None,
        }
    }

    pub fn text_edit(&self) -> Option<&TextEdit> {
        self.text_edit.as_ref()
    }

    pub fn text_edit_mut(&mut self) -> Option<&mut TextEdit> {
        self.text_edit.as_mut()
    }

    pub fn crop_draft(&self) -> Option<Rect> {
        self.crop_draft
    }

    /// The selected object, if it still exists.
    pub fn selected(&self) -> Option<&Object> {
        self.selected.and_then(|id| self.doc.object(id))
    }

    pub fn select(&mut self, id: Option<ObjectId>) {
        self.selected = id.filter(|id| self.doc.object(*id).is_some());
    }

    /// The area shown on the canvas: the whole image while cropping, else the visible area.
    pub fn shown_rect(&self) -> Rect {
        if self.tool == Tool::Crop {
            Document::new(self.doc.canvas).visible_rect()
        } else {
            self.doc.visible_rect()
        }
    }

    fn exec(&mut self, cmd: Command, merge: bool) -> bool {
        let r = if merge {
            self.history.apply_merging(&mut self.doc, cmd)
        } else {
            self.history.apply(&mut self.doc, cmd)
        };
        match r {
            Ok(()) => {
                self.revision += 1;
                true
            }
            Err(e) => {
                tracing::warn!(error = %e, "edit rejected");
                false
            }
        }
    }

    /// Switches tool, finishing any text edit and dropping an unapplied crop.
    pub fn set_tool(&mut self, tool: Tool) {
        self.commit_text();
        self.end_gesture();
        if tool != Tool::Crop {
            self.crop_draft = None;
        } else if self.tool != Tool::Crop {
            self.crop_draft = self.doc.crop;
        }
        self.tool = tool;
    }

    pub fn undo(&mut self) {
        self.commit_text();
        self.end_gesture();
        if self.history.undo(&mut self.doc) {
            self.revision += 1;
            self.select(self.selected);
        }
    }

    pub fn redo(&mut self) {
        self.commit_text();
        self.end_gesture();
        if self.history.redo(&mut self.doc) {
            self.revision += 1;
            self.select(self.selected);
        }
    }

    pub fn delete_selected(&mut self) {
        if let Some(o) = self.selected().filter(|o| !o.locked) {
            let id = o.id;
            self.exec(Command::Remove { id }, false);
            self.selected = None;
        }
    }

    /// Moves the selection by whole pixels (arrow keys). Repeats while a key is held merge
    /// into one undo step until [`seal`](Self::seal).
    pub fn nudge(&mut self, dx: f32, dy: f32) {
        if let Some(o) = self.selected().filter(|o| !o.locked) {
            let ids = vec![o.id];
            self.exec(Command::Move { ids, dx, dy }, true);
        }
    }

    /// Esc: cancels a crop in progress, else clears the selection.
    pub fn escape(&mut self) {
        if self.text_edit.is_some() {
            self.commit_text();
        } else if self.tool == Tool::Crop {
            self.crop_draft = self.doc.crop;
        } else {
            self.selected = None;
        }
    }

    /// Applies the crop being drawn (Enter, or the Apply button).
    pub fn apply_crop(&mut self) {
        if self.tool == Tool::Crop && self.crop_draft.is_some() && self.crop_draft != self.doc.crop
        {
            self.exec(
                Command::Crop {
                    rect: self.crop_draft,
                },
                false,
            );
        }
    }

    /// Removes the crop so the whole image shows again.
    pub fn reset_crop(&mut self) {
        self.crop_draft = None;
        if self.doc.crop.is_some() {
            self.exec(Command::Crop { rect: None }, false);
        }
    }

    /// The style the properties panel shows: the selection's, else the current tool's.
    pub fn current_style(&self) -> Option<Style> {
        if let Some(o) = self.selected() {
            return Some(o.style.clone());
        }
        if let Some(t) = &self.text_edit {
            return Some(t.style.clone());
        }
        StyleSlot::of_tool(self.tool).map(|s| self.styles.get(s).clone())
    }

    /// Sets the style from the properties panel: restyles the selection (remembering it for the
    /// next object of that kind), or changes the current tool's default. `merge` folds slider
    /// drags into one undo step.
    pub fn set_style(&mut self, style: Style, merge: bool) {
        if let Some(t) = &mut self.text_edit {
            t.style = style.clone();
            *self.styles.get_mut(StyleSlot::Text) = style;
            return;
        }
        if let Some(o) = self.selected() {
            let slot = StyleSlot::of_kind(&o.kind);
            if o.style != style {
                // One replace, so a text box's height follows its new font size in the same
                // undo step.
                let new = fit_text(
                    Object {
                        style: style.clone(),
                        ..o.clone()
                    },
                    &self.measure,
                );
                self.exec(Command::Replace { objects: vec![new] }, merge);
            }
            if let Some(slot) = slot {
                *self.styles.get_mut(slot) = style;
            }
        } else if let Some(slot) = StyleSlot::of_tool(self.tool) {
            *self.styles.get_mut(slot) = style;
        }
    }

    /// Replaces the selected object with `o` (same id), e.g. to bend an arrow or change a shape.
    pub fn replace_selected(&mut self, o: Object) {
        let o = fit_text(o, &self.measure);
        if self.selected().is_some_and(|s| s.id == o.id && *s != o) {
            self.exec(Command::Replace { objects: vec![o] }, false);
        }
    }

    /// Shows or hides an object (layers panel eye).
    pub fn toggle_hidden(&mut self, id: ObjectId) {
        if let Some(o) = self.doc.object(id) {
            let o = Object {
                hidden: !o.hidden,
                ..o.clone()
            };
            self.exec(Command::Replace { objects: vec![o] }, false);
        }
    }

    /// Ends the history gesture (pointer released, slider let go).
    pub fn seal(&mut self) {
        self.history.seal();
    }

    fn end_gesture(&mut self) {
        self.gesture = None;
        self.history.seal();
    }

    fn hit(&self, p: Point, tol: f32) -> Option<ObjectId> {
        self.doc
            .objects
            .iter()
            .rev()
            .find(|o| !o.hidden && hits(o, p, tol))
            .map(|o| o.id)
    }

    /// The handle of the selected object under `p`, if any.
    pub fn handle_at(&self, p: Point, tol: f32) -> Option<Handle> {
        let o = self.selected().filter(|o| !o.locked)?;
        handles(o)
            .into_iter()
            .find(|(_, at)| (at.x - p.x).abs() <= tol && (at.y - p.y).abs() <= tol)
            .map(|(h, _)| h)
    }

    /// Primary button pressed at `p`. `px` is the size of one screen pixel in document pixels
    /// (1 / zoom), so tolerances stay constant on screen.
    pub fn pointer_down(&mut self, p: Point, px: f32) {
        let was_editing = self.text_edit.is_some();
        self.commit_text();
        self.history.seal();
        if was_editing && self.tool == Tool::Text {
            // This click only finishes the text box.
            self.gesture = Some(Gesture::Idle);
            return;
        }
        let tol = HIT_PX * px;
        if self.tool != Tool::Crop
            && self.tool != Tool::Text
            && let Some(handle) = self.handle_at(p, HANDLE_GRAB_PX * px)
        {
            let origin = self
                .selected()
                .expect("handle_at needs a selection")
                .clone();
            self.gesture = Some(Gesture::Handle { handle, origin });
            return;
        }
        self.gesture = Some(match self.tool {
            Tool::Select => {
                if let Some(id) = self.hit(p, tol) {
                    self.selected = Some(id);
                    Gesture::Move { id, last: p }
                } else {
                    self.selected = None;
                    Gesture::Idle
                }
            }
            Tool::Arrow | Tool::Shape => Gesture::Draw { start: p, id: None },
            Tool::Text => {
                // Clicking an existing text edits it; elsewhere starts a new box.
                let existing = self
                    .hit(p, tol)
                    .and_then(|id| self.doc.object(id))
                    .filter(|o| matches!(o.kind, ObjectKind::Text { .. }) && !o.locked);
                if let Some(o) = existing {
                    let id = o.id;
                    self.begin_text_edit(id);
                } else {
                    let style = self.styles.text.clone();
                    let (_, h) = (self.measure)(&style, "", DEFAULT_TEXT_WIDTH);
                    self.selected = None;
                    self.text_edit = Some(TextEdit {
                        id: ObjectId::new(),
                        is_new: true,
                        rect: Rect::new(p.x, p.y, DEFAULT_TEXT_WIDTH, h),
                        text: String::new(),
                        style,
                    });
                }
                Gesture::Idle
            }
            // The draft only changes once the pointer moves, so a stray click keeps it.
            Tool::Crop => Gesture::Crop { start: p },
        });
    }

    /// Pointer moved to `p` with the button held. `px` as for [`pointer_down`](Self::pointer_down).
    pub fn pointer_drag(&mut self, p: Point, px: f32) {
        let Some(g) = self.gesture.clone() else {
            return;
        };
        match g {
            Gesture::Draw { start, id: None } => {
                if (p.x - start.x).hypot(p.y - start.y) < DRAG_THRESHOLD_PX * px {
                    return;
                }
                let o = self.new_object(start, p);
                let id = o.id;
                if self.exec(
                    Command::Insert {
                        index: usize::MAX,
                        object: o,
                    },
                    true,
                ) {
                    self.selected = Some(id);
                    self.gesture = Some(Gesture::Draw {
                        start,
                        id: Some(id),
                    });
                }
            }
            Gesture::Draw {
                start,
                id: Some(id),
            } => {
                let mut o = self.new_object(start, p);
                o.id = id;
                self.exec(Command::Replace { objects: vec![o] }, true);
            }
            Gesture::Move { id, last } => {
                if self.doc.object(id).is_some_and(|o| o.locked) {
                    return;
                }
                let (dx, dy) = (p.x - last.x, p.y - last.y);
                if dx != 0.0 || dy != 0.0 {
                    self.exec(
                        Command::Move {
                            ids: vec![id],
                            dx,
                            dy,
                        },
                        true,
                    );
                    self.gesture = Some(Gesture::Move { id, last: p });
                }
            }
            Gesture::Handle { handle, origin } => {
                let o = fit_text(drag_handle(&origin, handle, p), &self.measure);
                self.exec(Command::Replace { objects: vec![o] }, true);
            }
            Gesture::Crop { start } => {
                if (p.x - start.x).hypot(p.y - start.y) < DRAG_THRESHOLD_PX * px {
                    return;
                }
                // Whole pixels only, at least MIN_CROP on each side.
                let snap = |q: Point| Point::new(q.x.round(), q.y.round());
                let canvas = Document::new(self.doc.canvas).visible_rect();
                if let Some(r) = Rect::from_points(snap(start), snap(p)).intersect(&canvas)
                    && r.width >= MIN_CROP
                    && r.height >= MIN_CROP
                {
                    self.crop_draft = Some(r);
                }
            }
            Gesture::Idle => {}
        }
    }

    /// Primary button released.
    pub fn pointer_up(&mut self) {
        self.end_gesture();
    }

    /// Double-click: edit a text object under the pointer.
    pub fn double_click(&mut self, p: Point, px: f32) {
        if let Some(id) = self.hit(p, HIT_PX * px)
            && self
                .doc
                .object(id)
                .is_some_and(|o| matches!(o.kind, ObjectKind::Text { .. }) && !o.locked)
        {
            self.end_gesture();
            self.begin_text_edit(id);
        }
    }

    fn begin_text_edit(&mut self, id: ObjectId) {
        let Some(o) = self.doc.object(id) else { return };
        let ObjectKind::Text { rect, text } = &o.kind else {
            return;
        };
        self.selected = None;
        self.text_edit = Some(TextEdit {
            id,
            is_new: false,
            rect: *rect,
            text: text.clone(),
            style: o.style.clone(),
        });
    }

    /// Finishes the text edit: adds, updates or (when emptied) removes the text object.
    /// `measure(style, text, width)` gives the size the text needs, to fit the box height.
    pub fn commit_text(&mut self) {
        let Some(t) = self.text_edit.take() else {
            return;
        };
        let empty = t.text.trim().is_empty();
        let object = fit_text(
            Object {
                id: t.id,
                style: t.style,
                ..Object::new(ObjectKind::Text {
                    rect: t.rect,
                    text: t.text,
                })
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

    /// The object a drag from `a` to `b` draws with the current tool.
    fn new_object(&self, a: Point, b: Point) -> Object {
        let (kind, style) = match self.tool {
            Tool::Shape => (
                ObjectKind::Shape {
                    rect: Rect::from_points(a, b),
                    shape: self.shape_kind,
                },
                self.styles.shape.clone(),
            ),
            _ => (
                ObjectKind::Arrow {
                    start: a,
                    end: b,
                    control: None,
                },
                self.styles.arrow.clone(),
            ),
        };
        Object {
            style,
            ..Object::new(kind)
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

/// Quick style presets: (stroke colour, stroke width).
pub const PRESETS: [(Color, f32); 4] = [
    (Color::ANNOTATION_RED, 4.0),
    (Color::HIGHLIGHT_YELLOW, 6.0),
    (Color::rgb(0x3B, 0x82, 0xF6), 3.0),
    (Color::WHITE, 5.0),
];

#[cfg(test)]
mod tests;
