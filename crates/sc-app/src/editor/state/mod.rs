//! Editor logic with no UI types: tools, selection, gestures and text editing, all expressed
//! as [`Command`]s on the document so every change is undoable. Coordinates are document
//! (base-image) pixels.

use std::sync::Arc;

use sc_core::{
    Color, Command, Document, History, Object, ObjectId, ObjectKind, Point, Rect, Style, StyleSlot,
};

mod create;
mod handles;
mod text;
mod tools;

pub use create::{simplify, source_for_zoom, zoom_of};
pub use handles::{Handle, drag_handle, handles, hits};
pub use text::{
    DEFAULT_CALLOUT_WIDTH, DEFAULT_TEXT_WIDTH, TextEdit, callout_height, default_tail, fit_text,
};
pub use tools::{BLUR_RANGE, SWATCHES, Tool, ToolOptions, ToolStyles, ZOOM_RANGE};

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
    /// A callout's bubble being dragged out; the text box opens on release.
    Callout {
        start: Point,
        rect: Option<Rect>,
    },
    /// A freehand stroke being drawn; it becomes an object on release. `px` is the size of
    /// one screen pixel in document pixels.
    Pen {
        points: Vec<Point>,
        px: f32,
    },
    /// Pressed on empty canvas with the select tool: nothing to do until release.
    Idle,
}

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

/// The editor's document and everything the tools need.
pub struct EditorState {
    doc: Document,
    history: History,
    tool: Tool,
    selected: Option<ObjectId>,
    pub styles: ToolStyles,
    pub tool_opts: ToolOptions,
    /// The tool to return to after the colour picker takes a colour.
    picker_return: Tool,
    /// Where the colour picker was clicked, for the editor to read the pixel.
    pick: Option<Point>,
    gesture: Option<Gesture>,
    text_edit: Option<TextEdit>,
    crop_draft: Option<Rect>,
    /// Bumped on every document change, so views know when to redraw.
    revision: u64,
    /// The document as last saved or exported; edits are what differs from it.
    saved: Document,
    measure: Measure,
    /// A short message about an edit that was refused, for the editor to show once.
    notice: Option<String>,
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
            tool_opts: ToolOptions::default(),
            picker_return: Tool::Select,
            pick: None,
            gesture: None,
            text_edit: None,
            crop_draft: None,
            revision: 0,
            notice: None,
        }
    }

    /// The message for the last refused edit, if any; cleared by reading it.
    pub fn take_notice(&mut self) -> Option<String> {
        self.notice.take()
    }

    /// True when the document already holds as many objects as a capture may.
    pub(super) fn at_object_cap(&self) -> bool {
        self.doc.objects.len() + self.doc.unknown_objects.len() >= sc_core::MAX_OBJECTS
    }

    pub(super) fn notice_too_many(&mut self) {
        self.notice = Some(format!(
            "Can't add more: a capture holds at most {} annotations",
            sc_core::MAX_OBJECTS
        ));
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

    /// The text measurer, for fitting boxes outside the state.
    pub fn measurer(&self) -> Measure {
        Arc::clone(&self.measure)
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
                if e == sc_core::command::CommandError::TooManyObjects {
                    self.notice_too_many();
                }
                false
            }
        }
    }

    /// Switches tool, finishing any text edit and dropping an unapplied crop.
    pub fn set_tool(&mut self, tool: Tool) {
        self.commit_text();
        self.end_gesture();
        if tool == Tool::Picker && self.tool != Tool::Picker {
            self.picker_return = self.tool;
        }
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

    /// Deletes the selection. Deleting a step badge renumbers the later badges of its
    /// sequence down by one, in the same undo step.
    pub fn delete_selected(&mut self) {
        let Some(o) = self.selected().filter(|o| !o.locked) else {
            return;
        };
        let id = o.id;
        let mut cmds = vec![Command::Remove { id }];
        if let ObjectKind::Step {
            value, sequence, ..
        } = o.kind
        {
            let later: Vec<Object> = self
                .doc
                .objects
                .iter()
                .filter_map(|x| match x.kind {
                    ObjectKind::Step {
                        center,
                        value: v,
                        sequence: s,
                    } if s == sequence && v > value => Some(Object {
                        kind: ObjectKind::Step {
                            center,
                            value: v - 1,
                            sequence: s,
                        },
                        ..x.clone()
                    }),
                    _ => None,
                })
                .collect();
            if !later.is_empty() {
                cmds.push(Command::Replace { objects: later });
            }
        }
        let cmd = if cmds.len() == 1 {
            cmds.remove(0)
        } else {
            Command::Batch(cmds)
        };
        self.exec(cmd, false);
        self.selected = None;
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

    /// Sets the document's effects and output scale (Image size and Effects). `merge` folds
    /// slider drags into one undo step. Values out of range are refused.
    pub fn set_frame(
        &mut self,
        effects: sc_core::Effects,
        scale: Option<f32>,
        merge: bool,
    ) -> bool {
        if (effects, scale) != (self.doc.effects, self.doc.scale) {
            return self.exec(Command::Frame { effects, scale }, merge);
        }
        true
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
        self.tool.slot().map(|s| self.styles.get(s).clone())
    }

    /// The style slot the properties panel is showing.
    pub fn current_slot(&self) -> Option<StyleSlot> {
        if let Some(o) = self.selected() {
            return StyleSlot::of_kind(&o.kind);
        }
        if let Some(t) = &self.text_edit {
            return Some(t.slot());
        }
        self.tool.slot()
    }

    /// Sets the style from the properties panel: restyles the selection (remembering it for the
    /// next object of that kind), or changes the current tool's default. `merge` folds slider
    /// drags into one undo step.
    pub fn set_style(&mut self, style: Style, merge: bool) {
        if let Some(t) = &mut self.text_edit {
            t.style = style.clone();
            *self.styles.get_mut(t.slot()) = style;
            return;
        }
        if let Some(o) = self.selected() {
            if o.locked {
                return;
            }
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
        } else if let Some(slot) = self.tool.slot() {
            *self.styles.get_mut(slot) = style;
        }
    }

    /// Sets the tool options from the properties panel and applies the ones that fit to the
    /// selected object (blur strength and mode, spotlight darkness, magnifier zoom and shape,
    /// step sequence, shape kind). `merge` folds slider drags into one undo step.
    pub fn set_options(&mut self, opts: ToolOptions, merge: bool) {
        self.tool_opts = opts;
        let Some(o) = self.selected().filter(|o| !o.locked) else {
            return;
        };
        let mut new = o.clone();
        match &mut new.kind {
            ObjectKind::Shape { shape, .. } => *shape = opts.shape,
            ObjectKind::Blur {
                radius, pixelate, ..
            } => {
                *radius = opts.blur;
                *pixelate = opts.pixelate;
            }
            ObjectKind::Spotlight { dim, .. } => *dim = opts.dim,
            ObjectKind::Magnify {
                source,
                rect,
                circle,
            } => {
                // Only a changed zoom moves the source; a lens resized by its handles has a
                // different aspect from its source, and a shape toggle must not reshape it.
                if (opts.zoom - zoom_of(*source, *rect)).abs() > 1e-3 {
                    *source = source_for_zoom(*source, *rect, opts.zoom);
                }
                *circle = opts.circle;
            }
            ObjectKind::Step {
                value, sequence, ..
            } if *sequence != opts.sequence => {
                *sequence = opts.sequence;
                *value = self.doc.next_step_value(opts.sequence);
            }
            _ => {}
        }
        if new != *o {
            self.exec(Command::Replace { objects: vec![new] }, merge);
        }
    }

    /// The tool options as they apply to the selection: its own values where it has them.
    pub fn current_options(&self) -> ToolOptions {
        let mut opts = self.tool_opts;
        if let Some(o) = self.selected() {
            match &o.kind {
                ObjectKind::Shape { shape, .. } => opts.shape = *shape,
                ObjectKind::Blur {
                    radius, pixelate, ..
                } => {
                    opts.blur = *radius;
                    opts.pixelate = *pixelate;
                }
                ObjectKind::Spotlight { dim, .. } => opts.dim = *dim,
                ObjectKind::Magnify {
                    source,
                    rect,
                    circle,
                } => {
                    opts.zoom = zoom_of(*source, *rect);
                    opts.circle = *circle;
                }
                ObjectKind::Step { sequence, .. } => opts.sequence = *sequence,
                _ => {}
            }
        }
        opts
    }

    /// The point the colour picker was clicked at, once; the editor reads the pixel there
    /// and calls [`apply_pick`](Self::apply_pick).
    pub fn take_pick(&mut self) -> Option<Point> {
        self.pick.take()
    }

    /// Puts a picked colour into the current style (the selection's, else the tool's the
    /// picker was opened from) and goes back to that tool.
    pub fn apply_pick(&mut self, color: Color) {
        let back = self.picker_return;
        if let Some(o) = self.selected().filter(|o| !o.locked) {
            let style = Style {
                stroke: color,
                ..o.style.clone()
            };
            self.set_style(style, false);
        } else if let Some(slot) = back.slot() {
            self.styles.get_mut(slot).stroke = color;
        }
        self.set_tool(back);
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

    /// Locks or unlocks an object (layers panel padlock). A locked object cannot be picked on
    /// the canvas, moved, resized, restyled or deleted until it is unlocked.
    pub fn toggle_locked(&mut self, id: ObjectId) {
        if let Some(o) = self.doc.object(id) {
            let o = Object {
                locked: !o.locked,
                ..o.clone()
            };
            self.exec(Command::Replace { objects: vec![o] }, false);
        }
    }

    /// Moves an object one step towards the front (`up`) or back of the stack.
    pub fn restack(&mut self, id: ObjectId, up: bool) {
        let Some(i) = self.doc.objects.iter().position(|o| o.id == id) else {
            return;
        };
        let to = if up {
            i + 1
        } else if i > 0 {
            i - 1
        } else {
            return;
        };
        if to < self.doc.objects.len() {
            self.exec(Command::Reorder { id, index: to }, false);
        }
    }

    /// The pen stroke being drawn, for the canvas to show until it is finished.
    pub fn pen_preview(&self) -> Option<(&[Point], &Style)> {
        match &self.gesture {
            Some(Gesture::Pen { points, .. }) => {
                Some((points.as_slice(), self.styles.get(StyleSlot::Pen)))
            }
            _ => None,
        }
    }

    /// The callout bubble being dragged out, before its text box opens.
    pub fn callout_draft(&self) -> Option<Rect> {
        match &self.gesture {
            Some(Gesture::Callout { rect, .. }) => *rect,
            _ => None,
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

    /// The topmost visible, unlocked object at `p`.
    fn hit(&self, p: Point, tol: f32) -> Option<ObjectId> {
        self.doc
            .objects
            .iter()
            .rev()
            .find(|o| !o.hidden && !o.locked && hits(o, p, tol))
            .map(|o| o.id)
    }

    /// The text box or callout under `p`, if it can be edited.
    fn text_at(&self, p: Point, tol: f32) -> Option<ObjectId> {
        self.hit(p, tol).filter(|id| {
            self.doc.object(*id).is_some_and(|o| {
                matches!(o.kind, ObjectKind::Text { .. } | ObjectKind::Callout { .. })
            })
        })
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
        if was_editing && matches!(self.tool, Tool::Text | Tool::Callout) {
            // This click only finishes the text box.
            self.gesture = Some(Gesture::Idle);
            return;
        }
        let tol = HIT_PX * px;
        if !matches!(
            self.tool,
            Tool::Crop | Tool::Text | Tool::Picker | Tool::Pen
        ) && let Some(handle) = self.handle_at(p, HANDLE_GRAB_PX * px)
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
            Tool::Callout => match self.text_at(p, tol) {
                Some(id) => {
                    self.begin_text_edit(id);
                    Gesture::Idle
                }
                None => Gesture::Callout {
                    start: p,
                    rect: None,
                },
            },
            Tool::Arrow
            | Tool::Shape
            | Tool::Highlight
            | Tool::Blur
            | Tool::Spotlight
            | Tool::Magnify => Gesture::Draw { start: p, id: None },
            Tool::Text => {
                // Clicking an existing text edits it; elsewhere starts a new box.
                if let Some(id) = self.text_at(p, tol) {
                    self.begin_text_edit(id);
                } else {
                    self.begin_new_text(Rect::new(p.x, p.y, DEFAULT_TEXT_WIDTH, 0.0), None);
                }
                Gesture::Idle
            }
            Tool::Step => self.place_step(p),
            Tool::Pen => Gesture::Pen {
                points: vec![p],
                px,
            },
            Tool::Picker => {
                self.pick = Some(p);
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
            Gesture::Callout { start, .. } => {
                if (p.x - start.x).hypot(p.y - start.y) >= DRAG_THRESHOLD_PX * px {
                    self.gesture = Some(Gesture::Callout {
                        start,
                        rect: Some(Rect::from_points(start, p)),
                    });
                }
            }
            Gesture::Pen { mut points, px } => {
                let last = points.last().copied().unwrap_or(p);
                if points.len() < create::MAX_PEN_DRAW_POINTS
                    && (p.x - last.x).hypot(p.y - last.y) >= px
                {
                    points.push(p);
                    self.gesture = Some(Gesture::Pen { points, px });
                }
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
        match self.gesture.take() {
            Some(Gesture::Callout { start, rect }) => {
                let rect = rect
                    .filter(|r| r.width >= 24.0)
                    .unwrap_or_else(|| Rect::new(start.x, start.y, DEFAULT_CALLOUT_WIDTH, 0.0));
                self.begin_new_text(rect, Some(default_tail(rect)));
            }
            Some(Gesture::Pen { points, px }) => {
                let points = simplify(&points, px * 0.5);
                let mut o = Object::new(ObjectKind::Pen { points });
                o.style = self.styles.get(StyleSlot::Pen).clone();
                let id = o.id;
                if self.exec(
                    Command::Insert {
                        index: usize::MAX,
                        object: o,
                    },
                    false,
                ) {
                    self.selected = Some(id);
                }
            }
            _ => {}
        }
        self.end_gesture();
    }

    /// Double-click: edit a text box or callout under the pointer.
    pub fn double_click(&mut self, p: Point, px: f32) {
        if let Some(id) = self.text_at(p, HIT_PX * px) {
            self.end_gesture();
            self.begin_text_edit(id);
        }
    }

    /// Adds a step badge at `p` with the next value of the current sequence; dragging right
    /// after moves it.
    fn place_step(&mut self, p: Point) -> Gesture {
        let sequence = self.tool_opts.sequence;
        let mut o = Object::new(ObjectKind::Step {
            center: p,
            value: self
                .doc
                .next_step_value(sequence)
                .min(sc_core::object::MAX_STEP),
            sequence,
        });
        o.style = self.styles.get(StyleSlot::Step).clone();
        let id = o.id;
        if self.exec(
            Command::Insert {
                index: usize::MAX,
                object: o,
            },
            true,
        ) {
            self.selected = Some(id);
            Gesture::Move { id, last: p }
        } else {
            Gesture::Idle
        }
    }
}

#[cfg(test)]
mod tests;
