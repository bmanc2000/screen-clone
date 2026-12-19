//! Editor logic with no UI types: tools, selection, gestures and text editing, all expressed
//! as [`Command`]s on the document so every change is undoable. Coordinates are document
//! (base-image) pixels.

use sc_core::{
    Color, Command, Document, History, LineCap, Object, ObjectId, ObjectKind, Point, Rect,
    ShapeKind, Style,
};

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

/// A grab point on the selected object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handle {
    /// One of the eight bounding-box handles: x and y say which edge moves
    /// (-1 left/top, 0 none, 1 right/bottom).
    Box {
        x: i8,
        y: i8,
    },
    /// An arrow or line end.
    Start,
    End,
    /// The bend point of an arrow (its curve's midpoint).
    Bend,
}

impl Handle {
    pub const BOX: [Handle; 8] = [
        Handle::Box { x: -1, y: -1 },
        Handle::Box { x: 0, y: -1 },
        Handle::Box { x: 1, y: -1 },
        Handle::Box { x: 1, y: 0 },
        Handle::Box { x: 1, y: 1 },
        Handle::Box { x: 0, y: 1 },
        Handle::Box { x: -1, y: 1 },
        Handle::Box { x: -1, y: 0 },
    ];
}

/// The handles of `o` and where they are.
pub fn handles(o: &Object) -> Vec<(Handle, Point)> {
    match &o.kind {
        ObjectKind::Arrow {
            start,
            end,
            control,
        } => vec![
            (Handle::Start, *start),
            (Handle::End, *end),
            (Handle::Bend, curve_mid(*start, *end, *control)),
        ],
        ObjectKind::Line { start, end } => vec![(Handle::Start, *start), (Handle::End, *end)],
        ObjectKind::Step { .. } => Vec::new(),
        _ => {
            let b = o.bounds();
            Handle::BOX
                .iter()
                .map(|h| {
                    let Handle::Box { x, y } = *h else {
                        unreachable!()
                    };
                    let px = b.x + b.width * f32::from(x + 1) / 2.0;
                    let py = b.y + b.height * f32::from(y + 1) / 2.0;
                    (*h, Point::new(px, py))
                })
                .collect()
        }
    }
}

/// The point halfway along a straight or quadratic arrow.
pub fn curve_mid(start: Point, end: Point, control: Option<Point>) -> Point {
    match control {
        Some(c) => Point::new(
            0.25 * start.x + 0.5 * c.x + 0.25 * end.x,
            0.25 * start.y + 0.5 * c.y + 0.25 * end.y,
        ),
        None => Point::new(f32::midpoint(start.x, end.x), f32::midpoint(start.y, end.y)),
    }
}

/// `origin` with `handle` dragged to `p`.
pub fn drag_handle(origin: &Object, handle: Handle, p: Point) -> Object {
    let mut o = origin.clone();
    match (&mut o.kind, handle) {
        (ObjectKind::Arrow { start, .. } | ObjectKind::Line { start, .. }, Handle::Start) => {
            *start = p;
        }
        (ObjectKind::Arrow { end, .. } | ObjectKind::Line { end, .. }, Handle::End) => *end = p,
        (
            ObjectKind::Arrow {
                start,
                end,
                control,
            },
            Handle::Bend,
        ) => {
            // Choose the control point so the curve passes through `p` at its midpoint.
            *control = Some(Point::new(
                2.0 * p.x - f32::midpoint(start.x, end.x),
                2.0 * p.y - f32::midpoint(start.y, end.y),
            ));
        }
        (_, Handle::Box { x, y }) => {
            let b = origin.bounds();
            let (mut x0, mut y0, mut x1, mut y1) = (b.x, b.y, b.right(), b.bottom());
            match x {
                -1 => x0 = p.x,
                1 => x1 = p.x,
                _ => {}
            }
            match y {
                -1 => y0 = p.y,
                1 => y1 = p.y,
                _ => {}
            }
            return origin.with_bounds(Rect::from_points(Point::new(x0, y0), Point::new(x1, y1)));
        }
        _ => {}
    }
    o
}

/// Distance from `p` to the segment `a`–`b`.
fn segment_distance(p: Point, a: Point, b: Point) -> f32 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 {
        (((p.x - a.x) * dx + (p.y - a.y) * dy) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (p.x - (a.x + t * dx)).hypot(p.y - (a.y + t * dy))
}

/// Whether `p` is on `o`, with `tol` document pixels of slack. Lines and arrows are hit along
/// their stroke; everything else anywhere inside its bounds.
pub fn hits(o: &Object, p: Point, tol: f32) -> bool {
    let reach = o.style.stroke_width / 2.0 + tol;
    match &o.kind {
        ObjectKind::Arrow {
            start,
            end,
            control: Some(c),
        } => {
            const STEPS: u8 = 24;
            let at = |t: f32| {
                let u = 1.0 - t;
                Point::new(
                    u * u * start.x + 2.0 * u * t * c.x + t * t * end.x,
                    u * u * start.y + 2.0 * u * t * c.y + t * t * end.y,
                )
            };
            (0..STEPS).any(|i| {
                let (t0, t1) = (
                    f32::from(i) / f32::from(STEPS),
                    f32::from(i + 1) / f32::from(STEPS),
                );
                segment_distance(p, at(t0), at(t1)) <= reach
            })
        }
        ObjectKind::Arrow { start, end, .. } | ObjectKind::Line { start, end } => {
            segment_distance(p, *start, *end) <= reach
        }
        _ => {
            let b = o.bounds();
            Rect::new(
                b.x - reach,
                b.y - reach,
                b.width + 2.0 * reach,
                b.height + 2.0 * reach,
            )
            .contains(p)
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

/// The editor's document and everything the tools need.
#[derive(Debug)]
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
}

impl EditorState {
    pub fn new(doc: Document) -> Self {
        Self {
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

    /// True once anything has been changed (and not all undone).
    pub fn is_edited(&self) -> bool {
        self.history.can_undo()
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
    pub fn set_tool(&mut self, tool: Tool, measure: &impl Fn(&Style, &str, f32) -> (f32, f32)) {
        self.commit_text(measure);
        self.end_gesture();
        if tool != Tool::Crop {
            self.crop_draft = None;
        } else if self.tool != Tool::Crop {
            self.crop_draft = self.doc.crop;
        }
        self.tool = tool;
    }

    pub fn undo(&mut self, measure: &impl Fn(&Style, &str, f32) -> (f32, f32)) {
        self.commit_text(measure);
        self.end_gesture();
        if self.history.undo(&mut self.doc) {
            self.revision += 1;
            self.select(self.selected);
        }
    }

    pub fn redo(&mut self, measure: &impl Fn(&Style, &str, f32) -> (f32, f32)) {
        self.commit_text(measure);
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

    /// Moves the selection by whole pixels (arrow keys).
    pub fn nudge(&mut self, dx: f32, dy: f32) {
        if let Some(o) = self.selected().filter(|o| !o.locked) {
            let ids = vec![o.id];
            self.exec(Command::Move { ids, dx, dy }, false);
        }
    }

    /// Esc: cancels a crop in progress, else clears the selection.
    pub fn escape(&mut self, measure: &impl Fn(&Style, &str, f32) -> (f32, f32)) {
        if self.text_edit.is_some() {
            self.commit_text(measure);
        } else if self.tool == Tool::Crop {
            self.crop_draft = self.doc.crop;
        } else {
            self.selected = None;
        }
    }

    /// Applies the crop being drawn (Enter, or the Apply button).
    pub fn apply_crop(&mut self) {
        if self.tool == Tool::Crop && self.crop_draft != self.doc.crop {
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
            let (id, slot) = (o.id, StyleSlot::of_kind(&o.kind));
            if o.style != style {
                self.exec(
                    Command::Restyle {
                        ids: vec![id],
                        style: style.clone(),
                    },
                    merge,
                );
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
    pub fn pointer_down(
        &mut self,
        p: Point,
        px: f32,
        measure: &impl Fn(&Style, &str, f32) -> (f32, f32),
    ) {
        let was_editing = self.text_edit.is_some();
        self.commit_text(measure);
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
                    let (_, h) = measure(&style, "", DEFAULT_TEXT_WIDTH);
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
            Tool::Crop => {
                self.crop_draft = None;
                Gesture::Crop { start: p }
            }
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
                let o = drag_handle(&origin, handle, p);
                self.exec(Command::Replace { objects: vec![o] }, true);
            }
            Gesture::Crop { start } => {
                let canvas = Document::new(self.doc.canvas).visible_rect();
                self.crop_draft = Rect::from_points(start, p).intersect(&canvas);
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
    pub fn commit_text(&mut self, measure: &impl Fn(&Style, &str, f32) -> (f32, f32)) {
        let Some(t) = self.text_edit.take() else {
            return;
        };
        let empty = t.text.trim().is_empty();
        let (_, h) = measure(&t.style, &t.text, t.rect.width);
        let rect = Rect::new(t.rect.x, t.rect.y, t.rect.width, h.max(t.style.font_size));
        let object = Object {
            id: t.id,
            style: t.style,
            ..Object::new(ObjectKind::Text { rect, text: t.text })
        };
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
mod tests {
    use super::*;
    use sc_core::Size;

    fn measure(s: &Style, text: &str, _w: f32) -> (f32, f32) {
        #[allow(clippy::cast_precision_loss)]
        let lines = text.lines().count().max(1) as f32;
        (100.0, s.font_size * 1.2 * lines)
    }

    fn editor() -> EditorState {
        EditorState::new(Document::new(Size::new(800, 600)))
    }

    fn drag(e: &mut EditorState, a: Point, b: Point) {
        e.pointer_down(a, 1.0, &measure);
        let mid = Point::new(f32::midpoint(a.x, b.x), f32::midpoint(a.y, b.y));
        e.pointer_drag(mid, 1.0);
        e.pointer_drag(b, 1.0);
        e.pointer_up();
    }

    #[test]
    fn drawing_an_arrow_is_one_undo_step() {
        let mut e = editor();
        e.set_tool(Tool::Arrow, &measure);
        drag(&mut e, Point::new(10.0, 10.0), Point::new(100.0, 50.0));
        assert_eq!(e.doc().objects.len(), 1);
        let ObjectKind::Arrow { start, end, .. } = e.doc().objects[0].kind else {
            panic!("not an arrow")
        };
        assert_eq!(
            (start, end),
            (Point::new(10.0, 10.0), Point::new(100.0, 50.0))
        );
        assert_eq!(e.selected().map(|o| o.id), Some(e.doc().objects[0].id));
        e.undo(&measure);
        assert_eq!(e.doc().objects, [] as [sc_core::Object; 0]);
        e.redo(&measure);
        assert_eq!(e.doc().objects.len(), 1);
    }

    #[test]
    fn a_click_without_drag_draws_nothing() {
        let mut e = editor();
        e.set_tool(Tool::Shape, &measure);
        e.pointer_down(Point::new(5.0, 5.0), 1.0, &measure);
        e.pointer_drag(Point::new(5.5, 5.0), 1.0);
        e.pointer_up();
        assert_eq!(e.doc().objects, [] as [sc_core::Object; 0]);
        assert!(!e.can_undo());
    }

    #[test]
    fn select_move_and_delete() {
        let mut e = editor();
        e.set_tool(Tool::Shape, &measure);
        drag(&mut e, Point::new(10.0, 10.0), Point::new(60.0, 60.0));
        e.set_tool(Tool::Select, &measure);
        e.pointer_down(Point::new(500.0, 500.0), 1.0, &measure);
        e.pointer_up();
        assert!(e.selected().is_none());
        drag(&mut e, Point::new(30.0, 30.0), Point::new(40.0, 50.0));
        assert_eq!(
            e.doc().objects[0].bounds(),
            Rect::new(20.0, 30.0, 50.0, 50.0)
        );
        e.undo(&measure);
        assert_eq!(
            e.doc().objects[0].bounds(),
            Rect::new(10.0, 10.0, 50.0, 50.0)
        );
        e.nudge(1.0, 0.0);
        assert_eq!(e.doc().objects[0].bounds().x, 11.0);
        e.delete_selected();
        assert_eq!(e.doc().objects, [] as [sc_core::Object; 0]);
    }

    #[test]
    fn corner_handle_resizes() {
        let mut e = editor();
        e.set_tool(Tool::Shape, &measure);
        drag(&mut e, Point::new(10.0, 10.0), Point::new(60.0, 60.0));
        // Still on the shape tool: the bottom-right handle of the new shape is grabbable.
        drag(&mut e, Point::new(60.0, 60.0), Point::new(110.0, 90.0));
        assert_eq!(e.doc().objects.len(), 1);
        assert_eq!(
            e.doc().objects[0].bounds(),
            Rect::new(10.0, 10.0, 100.0, 80.0)
        );
    }

    #[test]
    fn bend_handle_curves_an_arrow_through_the_pointer() {
        let mut e = editor();
        e.set_tool(Tool::Arrow, &measure);
        drag(&mut e, Point::new(0.0, 0.0), Point::new(100.0, 0.0));
        drag(&mut e, Point::new(50.0, 0.0), Point::new(50.0, 40.0));
        let ObjectKind::Arrow {
            start,
            end,
            control,
        } = e.doc().objects[0].kind
        else {
            panic!()
        };
        assert_eq!(curve_mid(start, end, control), Point::new(50.0, 40.0));
    }

    #[test]
    fn arrows_are_hit_along_the_stroke_not_the_box() {
        let o = Object::new(ObjectKind::Arrow {
            start: Point::new(0.0, 0.0),
            end: Point::new(100.0, 100.0),
            control: None,
        });
        assert!(hits(&o, Point::new(50.0, 52.0), 2.0));
        assert!(!hits(&o, Point::new(90.0, 10.0), 2.0));
    }

    #[test]
    fn text_is_added_on_commit_and_removed_when_emptied() {
        let mut e = editor();
        e.set_tool(Tool::Text, &measure);
        e.pointer_down(Point::new(20.0, 20.0), 1.0, &measure);
        e.pointer_up();
        assert!(e.doc().objects.is_empty(), "nothing until committed");
        e.text_edit_mut().unwrap().text = "Hello\nworld".into();
        e.set_tool(Tool::Select, &measure);
        assert_eq!(e.doc().objects.len(), 1);
        let rect = e.doc().objects[0].bounds();
        assert!(
            (rect.height - 24.0 * 1.2 * 2.0).abs() < 0.01,
            "fitted to two lines"
        );
        // Double-click to edit, clear it, commit: the object goes.
        e.double_click(Point::new(30.0, 30.0), 1.0);
        e.text_edit_mut().unwrap().text.clear();
        e.escape(&measure);
        assert_eq!(e.doc().objects, [] as [sc_core::Object; 0]);
        e.undo(&measure);
        assert_eq!(e.doc().objects.len(), 1);
    }

    #[test]
    fn empty_new_text_adds_nothing() {
        let mut e = editor();
        e.set_tool(Tool::Text, &measure);
        e.pointer_down(Point::new(20.0, 20.0), 1.0, &measure);
        e.escape(&measure);
        assert_eq!(e.doc().objects, [] as [sc_core::Object; 0]);
        assert!(!e.can_undo());
    }

    #[test]
    fn crop_is_drawn_then_applied_and_undoable() {
        let mut e = editor();
        e.set_tool(Tool::Crop, &measure);
        drag(&mut e, Point::new(-50.0, 10.0), Point::new(200.0, 110.0));
        assert_eq!(e.crop_draft(), Some(Rect::new(0.0, 10.0, 200.0, 100.0)));
        assert_eq!(e.doc().crop, None, "not applied yet");
        e.apply_crop();
        assert_eq!(e.doc().crop, Some(Rect::new(0.0, 10.0, 200.0, 100.0)));
        assert_eq!(e.shown_rect(), Rect::new(0.0, 0.0, 800.0, 600.0));
        e.set_tool(Tool::Select, &measure);
        assert_eq!(e.shown_rect(), Rect::new(0.0, 10.0, 200.0, 100.0));
        e.undo(&measure);
        assert_eq!(e.doc().crop, None);
    }

    #[test]
    fn style_edits_restyle_the_selection_and_stick_for_the_tool() {
        let mut e = editor();
        e.set_tool(Tool::Arrow, &measure);
        drag(&mut e, Point::new(0.0, 0.0), Point::new(50.0, 50.0));
        let mut s = e.current_style().unwrap();
        for w in [5.0, 6.0, 7.0] {
            s.stroke_width = w;
            e.set_style(s.clone(), true);
        }
        e.seal();
        assert_eq!(e.doc().objects[0].style.stroke_width, 7.0);
        assert_eq!(e.styles.arrow.stroke_width, 7.0);
        e.undo(&measure);
        assert_eq!(
            e.doc().objects[0].style.stroke_width,
            4.0,
            "slider drag is one step"
        );
        // With nothing selected the panel edits the tool's default only.
        e.select(None);
        s.stroke = Color::BLACK;
        e.set_style(s, false);
        assert_eq!(e.styles.arrow.stroke, Color::BLACK);
        assert_ne!(e.doc().objects[0].style.stroke, Color::BLACK);
    }

    #[test]
    fn hidden_objects_toggle_and_are_not_hit() {
        let mut e = editor();
        e.set_tool(Tool::Shape, &measure);
        drag(&mut e, Point::new(10.0, 10.0), Point::new(60.0, 60.0));
        let id = e.doc().objects[0].id;
        e.toggle_hidden(id);
        e.set_tool(Tool::Select, &measure);
        e.pointer_down(Point::new(30.0, 30.0), 1.0, &measure);
        e.pointer_up();
        assert!(e.selected().is_none());
    }

    #[test]
    fn revision_changes_with_every_edit() {
        let mut e = editor();
        let r0 = e.revision();
        e.set_tool(Tool::Arrow, &measure);
        drag(&mut e, Point::new(0.0, 0.0), Point::new(50.0, 50.0));
        let r1 = e.revision();
        assert!(r1 > r0);
        e.undo(&measure);
        assert!(e.revision() > r1);
    }
}
