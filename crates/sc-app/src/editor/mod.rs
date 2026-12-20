//! The image editor window: top bar, tool rail, canvas, properties panel and filmstrip.
//!
//! All editing logic lives in [`state::EditorState`]; this module turns egui input into calls on
//! it and paints the result. Annotations on the canvas are drawn by `sc-render` (the same code
//! that exports), into a texture laid over the base image, so the canvas matches the export.

pub mod state;
pub mod view;
pub mod widgets;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Color32, ColorImage, CornerRadius, Event, Key, KeyboardShortcut, Modifiers,
    PointerButton, Pos2, Rect, Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, Vec2,
    pos2, vec2,
};
use sc_core::{Document, LineCap, Object, ObjectKind, Point, ShapeKind, Style};
use sc_render::{FontBook, PixelRect};

use crate::theme;
use crate::thumbs::Thumbnails;
use state::{EditorState, Handle, PRESETS, SWATCHES, Tool};
use view::{Mapping, View};
use widgets::{Icon, icon_button, icon_text_button, paint_icon, segmented, swatch, toggle};

/// Layout sizes from the design spec, in points.
pub const TOOL_RAIL: f32 = 56.0;
pub const PROPERTIES: f32 = 280.0;
pub const FILMSTRIP: f32 = 96.0;
pub const TOP_BAR: f32 = 52.0;
/// How long a status message stays on the canvas.
const STATUS_TTL: Duration = Duration::from_secs(6);

/// Most captures the filmstrip shows.
pub const FILMSTRIP_LEN: usize = 30;

/// Something the editor asks the app to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    NewCapture,
    OpenLibrary,
    Copy,
    /// Save the document into its `.scln` (Ctrl+S).
    Save,
    SaveAs,
    QuickExport,
    /// Retry the saves reported in the alert bar.
    RetrySaves,
    /// Switch to another capture from the filmstrip.
    OpenCapture(PathBuf),
}

/// What the app needs to save or export the current document.
#[derive(Debug, Clone)]
pub struct Export {
    pub doc: Document,
    pub image: Arc<image::RgbaImage>,
    /// `image` as PNG, the bytes of `base.png`.
    pub base_png: Arc<[u8]>,
    /// Bitmaps referenced by Image objects, by SHA-256.
    pub assets: BTreeMap<String, Arc<[u8]>>,
    /// The document's `.scln` file; `None` until it has one.
    pub path: Option<PathBuf>,
    /// File stem suggested for saving, e.g. `2026-12-19_10-04-31`.
    pub name: String,
    /// Which opened document this is: unique per [`Editor::open`], unlike `name`, which two
    /// captures in the same second share.
    pub generation: u64,
    /// The version of the annotations in `path` this document was opened from or last saved
    /// as (see [`sc_format::document_version`]); a save only replaces that version.
    pub version: Option<String>,
    /// Unique per export, increasing: tells two saves of the same document apart.
    pub seq: u64,
}

/// Source of [`Export::seq`].
static EXPORT_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

struct OpenImage {
    state: EditorState,
    image: Arc<image::RgbaImage>,
    base_png: Arc<[u8]>,
    assets: BTreeMap<String, Arc<[u8]>>,
    path: Option<PathBuf>,
    /// See [`Export::version`].
    version: Option<String>,
    /// The image premultiplied, for rendering canvas tiles. `None` only for an empty image.
    pixels: Option<sc_render::Pixmap>,
    name: String,
    generation: u64,
    base: TextureHandle,
}

/// A rendered tile of the canvas (base pixels plus annotations) and the document area it
/// covers.
struct Layer {
    texture: TextureHandle,
    area: Rect,
}

/// The two annotation layers. The static one holds every object except the one a gesture is
/// changing, and is re-rendered only when those objects (or the zoom level) change; the active
/// one is a small tile around the object being dragged, re-rendered on every move.
#[derive(Default)]
struct Layers {
    static_layer: Option<Layer>,
    /// What the static layer was rendered from: the objects it includes and the scale.
    static_key: Option<(Vec<Object>, u32)>,
    active: Option<Layer>,
    /// Revision, scale, active object and the text being edited (left out of the tile).
    active_key: Option<(u64, u32, sc_core::ObjectId, Option<sc_core::ObjectId>)>,
}

/// The editor window's state.
pub struct Editor {
    open: Option<OpenImage>,
    fonts: FontBook,
    view: View,
    layers: Layers,
    mapping: Option<Mapping>,
    status: Option<(String, Instant)>,
    title: String,
    /// The text box that has been given keyboard focus.
    focused_text: Option<sc_core::ObjectId>,
    /// Fonts already handed to egui for the inline text box, by name.
    egui_fonts: std::collections::HashSet<String>,
    /// Counts [`Editor::open`] calls; see [`Export::generation`].
    generation: u64,
    /// See [`Editor::set_alert`].
    alert: Option<String>,
    /// A new text box is still claiming keyboard focus from the click that opened it.
    focus_settling: bool,
    /// Recent library captures for the filmstrip, newest first.
    recent: Vec<sc_library::Entry>,
    thumbs: Option<Thumbnails>,
}

impl std::fmt::Debug for Editor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Editor")
            .field("open", &self.open.as_ref().map(|o| &o.name))
            .field("view", &self.view)
            .finish_non_exhaustive()
    }
}

fn c32(c: sc_core::Color) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r, c.g, c.b, c.a)
}

fn same_rgb(a: sc_core::Color, b: sc_core::Color) -> bool {
    (a.r, a.g, a.b) == (b.r, b.g, b.b)
}

impl Editor {
    pub fn new(fonts: FontBook) -> Self {
        Self {
            open: None,
            fonts,
            view: View::default(),
            layers: Layers::default(),
            mapping: None,
            status: None,
            title: String::new(),
            focused_text: None,
            egui_fonts: std::collections::HashSet::new(),
            generation: 0,
            alert: None,
            focus_settling: false,
            recent: Vec::new(),
            thumbs: None,
        }
    }

    /// Opens a plain `image` (not yet saved anywhere) for editing, replacing whatever was open.
    ///
    /// # Errors
    /// When the image cannot be encoded (it is empty).
    #[cfg(test)]
    pub fn open(
        &mut self,
        ctx: &egui::Context,
        image: image::RgbaImage,
        name: String,
    ) -> Result<(), sc_format::FormatError> {
        let doc = Document::new(sc_core::Size::new(image.width(), image.height()));
        let contents = sc_format::Contents::new(doc, image)?;
        self.open_contents(ctx, contents, None, None, name);
        Ok(())
    }

    /// Opens a document for editing, replacing whatever was open. `path` is its `.scln` file,
    /// which Save writes back to, and `version` the version of the annotations read from it.
    pub fn open_contents(
        &mut self,
        ctx: &egui::Context,
        contents: sc_format::Contents,
        path: Option<PathBuf>,
        version: Option<String>,
        name: String,
    ) {
        self.generation += 1;
        let sc_format::Contents {
            document,
            base: image,
            base_png,
            assets,
        } = contents;
        let base = ctx.load_texture(
            "editor-base",
            display_image(ctx, &image),
            TextureOptions::LINEAR,
        );
        let fonts = self.fonts.clone();
        let measure: state::Measure =
            Arc::new(move |s: &Style, t: &str, w: f32| sc_render::measure_text(&fonts, s, t, w));
        let pixels = sc_render::premultiplied(&image);
        self.open = Some(OpenImage {
            state: EditorState::new(document, measure),
            image,
            base_png,
            assets,
            path,
            version,
            pixels,
            name,
            generation: self.generation,
            base,
        });
        self.view = View::default();
        self.layers = Layers::default();
        self.focused_text = None;
    }

    /// The open document's file.
    pub fn path(&self) -> Option<&Path> {
        self.open.as_ref()?.path.as_deref()
    }

    /// The open document's file moved (to or from the trash): save there from now on.
    pub fn retarget(&mut self, from: &Path, to: &Path) {
        if let Some(o) = self.open.as_mut().filter(|o| {
            o.path
                .as_deref()
                .is_some_and(|p| sc_library::same_path(p, from))
        }) {
            o.path = Some(to.to_path_buf());
        }
    }

    /// The captures the filmstrip lists, newest first.
    pub fn set_recent(&mut self, recent: Vec<sc_library::Entry>) {
        self.recent = recent;
    }

    /// Where the filmstrip gets its thumbnails.
    pub fn set_thumbnails(&mut self, thumbs: Thumbnails) {
        self.thumbs = Some(thumbs);
    }

    /// True when the open image has edits that were not saved or exported.
    pub fn is_edited(&self) -> bool {
        self.open.as_ref().is_some_and(|o| o.state.is_edited())
    }

    /// Marks `doc` as saved to `path`, as annotations `version`, if it belongs to the
    /// document still open (`generation`).
    pub fn mark_saved(&mut self, generation: u64, doc: Document, path: PathBuf, version: String) {
        if let Some(o) = self.open.as_mut().filter(|o| o.generation == generation) {
            o.state.mark_saved(doc);
            o.path = Some(path);
            o.version = Some(version);
        }
    }

    /// The open document if it has unsaved changes, counting text still being typed (which is
    /// committed first).
    pub fn take_unsaved(&mut self) -> Option<Export> {
        self.open.as_mut()?.state.commit_text();
        if self.is_edited() {
            self.export()
        } else {
            None
        }
    }

    /// A message shown in a bar above the canvas until cleared, with a Retry button.
    pub fn set_alert(&mut self, alert: Option<String>) {
        self.alert = alert;
    }

    #[cfg(test)]
    pub fn state_mut(&mut self) -> Option<&mut EditorState> {
        self.open.as_mut().map(|o| &mut o.state)
    }

    #[cfg(test)]
    pub fn state(&self) -> Option<&EditorState> {
        self.open.as_ref().map(|o| &o.state)
    }

    /// The document to export, with any text being typed committed first.
    pub fn export(&mut self) -> Option<Export> {
        let open = self.open.as_mut()?;
        open.state.commit_text();
        Some(Export {
            doc: open.state.doc().clone(),
            image: Arc::clone(&open.image),
            base_png: Arc::clone(&open.base_png),
            assets: open.assets.clone(),
            path: open.path.clone(),
            name: open.name.clone(),
            generation: open.generation,
            version: open.version.clone(),
            seq: EXPORT_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        })
    }

    pub fn set_status(&mut self, msg: impl Into<String>) {
        self.status = Some((msg.into(), Instant::now()));
    }

    /// Document → screen mapping from the last frame.
    #[cfg(test)]
    pub fn mapping(&self) -> Option<Mapping> {
        self.mapping
    }

    /// Draws the whole editor into `ui`. `empty` fills the canvas when nothing is open.
    pub fn show(&mut self, ui: &mut Ui, empty: impl FnOnce(&mut Ui)) -> Vec<Action> {
        let mut actions = Vec::new();
        self.update_title(ui.ctx());
        self.shortcuts(ui, &mut actions);
        let t = *theme::tokens(ui.ctx().theme());

        egui::Panel::top("editor-top")
            .exact_size(TOP_BAR)
            .frame(
                egui::Frame::new()
                    .fill(t.surface)
                    .inner_margin(egui::Margin::symmetric(12, 10)),
            )
            .show(ui, |ui| self.top_bar(ui, &mut actions));
        if let Some(alert) = &self.alert {
            egui::Panel::top("editor-alert")
                .frame(
                    egui::Frame::new()
                        .fill(t.danger.gamma_multiply(0.18))
                        .inner_margin(egui::Margin::symmetric(16, 8)),
                )
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(alert).color(t.text));
                        if ui.button("Retry").clicked() {
                            actions.push(Action::RetrySaves);
                        }
                    });
                });
        }

        if self.open.is_none() {
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(t.bg))
                .show(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space(ui.available_height() * 0.3);
                        empty(ui);
                    });
                });
            return actions;
        }

        egui::Panel::bottom("editor-filmstrip")
            .exact_size(FILMSTRIP)
            .frame(
                egui::Frame::new()
                    .fill(t.surface)
                    .inner_margin(egui::Margin::symmetric(16, 12)),
            )
            .show(ui, |ui| self.filmstrip(ui, &mut actions));
        egui::Panel::left("editor-tools")
            .exact_size(TOOL_RAIL)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(t.surface)
                    .inner_margin(egui::Margin::symmetric(8, 12)),
            )
            .show(ui, |ui| self.tool_rail(ui));
        egui::Panel::right("editor-properties")
            .exact_size(PROPERTIES)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(t.surface)
                    .inner_margin(egui::Margin::same(16)),
            )
            .show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| self.properties(ui));
            });
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(t.bg))
            .show(ui, |ui| self.canvas(ui));

        // Slider and canvas gestures merge edits only while the pointer is held, and arrow-key
        // nudges only while a key is held.
        let arrows = [
            Key::ArrowLeft,
            Key::ArrowRight,
            Key::ArrowUp,
            Key::ArrowDown,
        ];
        if !ui.input(|i| i.pointer.any_down() || arrows.iter().any(|k| i.key_down(*k)))
            && let Some(o) = &mut self.open
        {
            o.state.seal();
        }
        actions
    }

    fn update_title(&mut self, ctx: &egui::Context) {
        let title = match &self.open {
            Some(o) if o.state.is_edited() => format!("Screen Clone - {} · edited", o.name),
            Some(o) => format!("Screen Clone - {}", o.name),
            None => "Screen Clone".to_owned(),
        };
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }

    fn shortcuts(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let typing = ui.ctx().egui_wants_keyboard_input();
        // A focused slider or other widget uses the arrow keys itself.
        let widget_focused = ui.ctx().memory(|m| m.focused().is_some());
        let shortcut = |m: Modifiers, k: Key| KeyboardShortcut::new(m, k);
        let ctrl_shift = Modifiers::COMMAND | Modifiers::SHIFT;
        ui.input_mut(|i| {
            // Ctrl+Shift+S first: Ctrl+S would match it too.
            if i.consume_shortcut(&shortcut(ctrl_shift, Key::S)) {
                actions.push(Action::SaveAs);
            }
            if i.consume_shortcut(&shortcut(Modifiers::COMMAND, Key::S)) {
                actions.push(Action::Save);
            }
            if i.consume_shortcut(&shortcut(Modifiers::COMMAND, Key::E)) {
                actions.push(Action::QuickExport);
            }
        });
        let Some(open) = &mut self.open else { return };
        let st = &mut open.state;
        if typing {
            return;
        }
        let mut zoom_to: Option<f32> = None;
        ui.input_mut(|i| {
            let copy = i.events.iter().any(|e| matches!(e, Event::Copy))
                || i.consume_shortcut(&shortcut(Modifiers::COMMAND, Key::C));
            if copy {
                i.events.retain(|e| !matches!(e, Event::Copy));
                actions.push(Action::Copy);
            }
            if i.consume_shortcut(&shortcut(ctrl_shift, Key::Z))
                || i.consume_shortcut(&shortcut(Modifiers::COMMAND, Key::Y))
            {
                st.redo();
            }
            if i.consume_shortcut(&shortcut(Modifiers::COMMAND, Key::Z)) {
                st.undo();
            }
            if i.consume_shortcut(&shortcut(Modifiers::COMMAND, Key::Num0)) {
                zoom_to = Some(0.0);
            }
            if i.consume_shortcut(&shortcut(Modifiers::COMMAND, Key::Num1)) {
                zoom_to = Some(1.0);
            }
            for tool in Tool::ALL {
                let key = match tool.shortcut() {
                    'V' => Key::V,
                    'A' => Key::A,
                    'R' => Key::R,
                    'T' => Key::T,
                    _ => Key::X,
                };
                if i.consume_key(Modifiers::NONE, key) {
                    st.set_tool(tool);
                }
            }
            if i.consume_key(Modifiers::NONE, Key::Delete)
                || i.consume_key(Modifiers::NONE, Key::Backspace)
            {
                st.delete_selected();
            }
            if i.consume_key(Modifiers::NONE, Key::Escape) {
                st.escape();
            }
            if i.consume_key(Modifiers::NONE, Key::Enter) {
                st.apply_crop();
            }
            if widget_focused {
                return;
            }
            let step = if i.modifiers.shift { 10.0 } else { 1.0 };
            for (key, dx, dy) in [
                (Key::ArrowLeft, -step, 0.0),
                (Key::ArrowRight, step, 0.0),
                (Key::ArrowUp, 0.0, -step),
                (Key::ArrowDown, 0.0, step),
            ] {
                if i.key_pressed(key) {
                    st.nudge(dx, dy);
                }
            }
        });
        if let (Some(z), Some(m)) = (zoom_to, self.mapping) {
            if z == 0.0 {
                self.view.fit();
            } else {
                self.view.set_zoom(&m, z);
            }
        }
    }

    #[allow(clippy::too_many_lines)] // one bar, left to right
    fn top_bar(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let has_doc = self.open.is_some();
        ui.horizontal_centered(|ui| {
            if icon_text_button(ui, Icon::Library, "Library", false).clicked() {
                actions.push(Action::OpenLibrary);
            }
            if icon_text_button(ui, Icon::Capture, "New capture", false).clicked() {
                actions.push(Action::NewCapture);
            }
            ui.add_space((ui.available_width() / 2.0 - 360.0).max(16.0));
            if let Some(open) = &mut self.open {
                let st = &mut open.state;
                if ui
                    .add_enabled_ui(st.can_undo(), |ui| {
                        icon_button(ui, Icon::Undo, "Undo (Ctrl+Z)", 32.0, false)
                    })
                    .inner
                    .clicked()
                {
                    st.undo();
                }
                if ui
                    .add_enabled_ui(st.can_redo(), |ui| {
                        icon_button(ui, Icon::Redo, "Redo (Ctrl+Y)", 32.0, false)
                    })
                    .inner
                    .clicked()
                {
                    st.redo();
                }
                ui.add_space(8.0);
                let zoom = self.view.zoom;
                let mut choice: Option<f32> = None;
                egui::ComboBox::from_id_salt("zoom")
                    .selected_text(format!("{:.0}%", zoom * 100.0))
                    .width(84.0)
                    .show_ui(ui, |ui| {
                        if ui.selectable_label(self.view.fit, "Fit (Ctrl+0)").clicked() {
                            choice = Some(0.0);
                        }
                        for z in [0.5, 1.0, 2.0, 4.0] {
                            if ui
                                .selectable_label(
                                    !self.view.fit && (zoom - z).abs() < 1e-3,
                                    format!("{:.0}%", z * 100.0),
                                )
                                .clicked()
                            {
                                choice = Some(z);
                            }
                        }
                    })
                    .response
                    .widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Zoom"));
                if let (Some(z), Some(m)) = (choice, self.mapping) {
                    if z == 0.0 {
                        self.view.fit();
                    } else {
                        self.view.set_zoom(&m, z);
                    }
                }
                let v = open.state.doc().visible_rect();
                ui.label(
                    egui::RichText::new(format!("{:.0} × {:.0} px", v.width, v.height))
                        .color(theme::tokens(ui.ctx().theme()).text_muted),
                );
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_enabled_ui(has_doc, |ui| {
                    if icon_text_button(ui, Icon::Export, "Export", true)
                        .on_hover_text("Save a PNG to the library folder (Ctrl+E)")
                        .clicked()
                    {
                        actions.push(Action::QuickExport);
                    }
                    if icon_text_button(ui, Icon::Export, "Save as", false)
                        .on_hover_text("Save as PNG, JPEG, WebP or BMP (Ctrl+Shift+S)")
                        .clicked()
                    {
                        actions.push(Action::SaveAs);
                    }
                    if icon_text_button(ui, Icon::Save, "Save", false)
                        .on_hover_text("Save the capture with its annotations (Ctrl+S)")
                        .clicked()
                    {
                        actions.push(Action::Save);
                    }
                    if icon_text_button(ui, Icon::Copy, "Copy", false)
                        .on_hover_text("Ctrl+C")
                        .clicked()
                    {
                        actions.push(Action::Copy);
                    }
                });
                let pref = ui.ctx().options(|o| o.theme_preference);
                if icon_button(ui, Icon::Theme, "Theme", 32.0, false)
                    .on_hover_text(theme::preference_label(pref))
                    .clicked()
                {
                    ui.ctx().set_theme(theme::next_preference(pref));
                }
            });
        });
    }

    fn tool_rail(&mut self, ui: &mut Ui) {
        let Some(open) = &mut self.open else { return };
        ui.vertical_centered(|ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            for tool in Tool::ALL {
                let icon = match tool {
                    Tool::Select => Icon::Select,
                    Tool::Arrow => Icon::Arrow,
                    Tool::Shape => Icon::Shape,
                    Tool::Text => Icon::Text,
                    Tool::Crop => Icon::Crop,
                };
                let label = format!("{} ({})", tool.label(), tool.shortcut());
                if icon_button(ui, icon, &label, 40.0, open.state.tool() == tool).clicked() {
                    open.state.set_tool(tool);
                }
            }
        });
    }

    fn filmstrip(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let t = *theme::tokens(ui.ctx().theme());
        let Some(open) = &self.open else { return };
        let current = open.path.as_deref();
        ui.horizontal_centered(|ui| {
            ui.vertical(|ui| {
                ui.add_space(14.0);
                ui.label(egui::RichText::new("Recent").strong().color(t.text));
                let n = self.recent.len();
                ui.label(
                    egui::RichText::new(format!("{n} capture{}", if n == 1 { "" } else { "s" }))
                        .small()
                        .color(t.text_muted),
                );
            });
            ui.add_space(24.0);
            egui::ScrollArea::horizontal()
                .id_salt("filmstrip")
                .show(ui, |ui| {
                    ui.horizontal_centered(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        // A document without a file (or not listed yet) is shown first.
                        if !self
                            .recent
                            .iter()
                            .any(|e| current.is_some_and(|c| sc_library::same_path(c, &e.path)))
                        {
                            #[allow(clippy::cast_precision_loss)]
                            let aspect =
                                open.image.width() as f32 / open.image.height().max(1) as f32;
                            film_tile(ui, &t, Some((&open.base, aspect)), true, &open.name);
                        }
                        for e in &self.recent {
                            let tex = self
                                .thumbs
                                .as_ref()
                                .and_then(|th| th.get(ui.ctx(), &e.path, e.modified_ns));
                            #[allow(clippy::cast_precision_loss)]
                            let aspect = e.width as f32 / e.height.max(1) as f32;
                            let selected =
                                current.is_some_and(|c| sc_library::same_path(c, &e.path));
                            let resp = film_tile(
                                ui,
                                &t,
                                tex.as_ref().map(|x| (x, aspect)),
                                selected,
                                e.title(),
                            );
                            if resp.clicked() && !selected {
                                actions.push(Action::OpenCapture(e.path.clone()));
                            }
                        }
                    });
                });
        });
    }

    #[allow(clippy::too_many_lines)] // one panel, top to bottom
    fn properties(&mut self, ui: &mut Ui) {
        let t = *theme::tokens(ui.ctx().theme());
        let Some(open) = &mut self.open else { return };
        let st = &mut open.state;
        let heading = |ui: &mut Ui, s: &str| {
            ui.add_space(10.0);
            ui.label(egui::RichText::new(s).color(t.text_muted));
            ui.add_space(4.0);
        };

        let selected = st.selected().cloned();
        ui.horizontal(|ui| {
            let title = selected.as_ref().map_or_else(
                || st.tool().label().to_owned(),
                |o| kind_name(&o.kind).to_owned(),
            );
            ui.label(egui::RichText::new(title).strong().size(16.0).color(t.text));
            if selected.is_some() {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(egui::RichText::new("1 selected").color(t.text_muted));
                });
            }
        });

        if st.tool() == Tool::Crop {
            heading(ui, "Crop");
            let draft = st.crop_draft();
            ui.label(match draft {
                Some(r) => format!(
                    "{:.0} × {:.0} px at {:.0}, {:.0}",
                    r.width, r.height, r.x, r.y
                ),
                None => "Drag on the image to choose the area to keep.".to_owned(),
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        draft.is_some() && draft != st.doc().crop,
                        egui::Button::new("Apply crop"),
                    )
                    .on_hover_text("Enter")
                    .clicked()
                {
                    st.apply_crop();
                }
                if ui
                    .add_enabled(
                        st.doc().crop.is_some() || draft.is_some(),
                        egui::Button::new("Reset"),
                    )
                    .clicked()
                {
                    st.reset_crop();
                }
            });
        } else if let Some(style) = st.current_style() {
            let mut s = style.clone();
            let kind = selected.as_ref().map(|o| &o.kind);
            let is_arrow = matches!(kind, Some(ObjectKind::Arrow { .. }))
                || (kind.is_none() && st.tool() == Tool::Arrow);
            let is_shape = matches!(kind, Some(ObjectKind::Shape { .. }))
                || (kind.is_none() && st.tool() == Tool::Shape);
            let is_text = matches!(kind, Some(ObjectKind::Text { .. }))
                || (kind.is_none() && (st.tool() == Tool::Text || st.text_edit().is_some()));
            let mut merge = false;

            if is_arrow || is_shape {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Presets").color(t.text_muted));
                });
                ui.horizontal(|ui| {
                    for (i, (color, width)) in PRESETS.iter().enumerate() {
                        let on =
                            same_rgb(s.stroke, *color) && (s.stroke_width - width).abs() < 0.01;
                        let (r, resp) = ui.allocate_exact_size(vec2(54.0, 44.0), Sense::click());
                        let resp = resp.on_hover_text(format!("Preset {}", i + 1));
                        ui.painter()
                            .rect_filled(r, CornerRadius::same(8), t.surface_2);
                        if on {
                            ui.painter().rect_stroke(
                                r,
                                CornerRadius::same(8),
                                Stroke::new(2.0, t.accent),
                                StrokeKind::Inside,
                            );
                        }
                        paint_icon(ui.painter(), r.shrink(12.0), Icon::Arrow, c32(*color));
                        if resp.clicked() {
                            s.stroke = *color;
                            s.stroke_width = *width;
                        }
                    }
                });
            }

            heading(ui, if is_text { "Text colour" } else { "Style" });
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 3.0;
                for c in SWATCHES {
                    if swatch(ui, Some(c32(c)), &c.to_string(), same_rgb(s.stroke, c)).clicked() {
                        s.stroke = c;
                    }
                }
            });
            if is_shape || is_text {
                heading(ui, "Fill");
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    if swatch(ui, None, "No fill", s.fill.a == 0).clicked() {
                        s.fill = sc_core::Color::TRANSPARENT;
                    }
                    for c in SWATCHES {
                        let on = s.fill.a > 0 && same_rgb(s.fill, c);
                        if swatch(ui, Some(c32(c)), &format!("Fill {c}"), on).clicked() {
                            // Shapes get a translucent fill so what is under stays readable.
                            s.fill = if is_shape {
                                sc_core::Color { a: 80, ..c }
                            } else {
                                c
                            };
                        }
                    }
                });
            }
            ui.add_space(8.0);
            egui::Grid::new("style-grid")
                .num_columns(2)
                .spacing([12.0, 10.0])
                .show(ui, |ui| {
                    if is_text {
                        merge |= slider_row(ui, "Size", &mut s.font_size, 8.0..=96.0, " px");
                        ui.label("Bold");
                        toggle(ui, "Bold", &mut s.bold);
                        ui.end_row();
                    } else {
                        merge |= slider_row(ui, "Width", &mut s.stroke_width, 1.0..=24.0, " px");
                    }
                    let mut pct = s.opacity * 100.0;
                    merge |= slider_row(ui, "Opacity", &mut pct, 10.0..=100.0, "%");
                    s.opacity = pct / 100.0;

                    if is_arrow {
                        if let Some(o) = selected.as_ref()
                            && let ObjectKind::Arrow {
                                start,
                                end,
                                control,
                            } = o.kind
                        {
                            ui.label("Line");
                            if let Some(i) = segmented(
                                ui,
                                "line",
                                &["Straight", "Curved"],
                                usize::from(control.is_some()),
                            ) {
                                let control = (i == 1).then(|| bend(start, end));
                                st.replace_selected(Object {
                                    kind: ObjectKind::Arrow {
                                        start,
                                        end,
                                        control,
                                    },
                                    ..o.clone()
                                });
                            }
                            ui.end_row();
                        }
                        ui.label("Heads");
                        let heads = match (s.start_cap, s.end_cap) {
                            (LineCap::Arrow, LineCap::Arrow) => 2,
                            (_, LineCap::Arrow) => 1,
                            _ => 0,
                        };
                        if let Some(i) = segmented(ui, "heads", &["None", "End", "Both"], heads) {
                            s.start_cap = if i == 2 {
                                LineCap::Arrow
                            } else {
                                LineCap::None
                            };
                            s.end_cap = if i == 0 {
                                LineCap::None
                            } else {
                                LineCap::Arrow
                            };
                        }
                        ui.end_row();
                    }
                    if is_shape {
                        let shapes = [
                            ShapeKind::Rectangle,
                            ShapeKind::RoundedRectangle,
                            ShapeKind::Ellipse,
                        ];
                        let current = match kind {
                            Some(ObjectKind::Shape { shape, .. }) => *shape,
                            _ => st.shape_kind,
                        };
                        ui.label("Shape");
                        let idx = shapes.iter().position(|k| *k == current).unwrap_or(0);
                        if let Some(i) =
                            segmented(ui, "shape", &["Rect", "Rounded", "Ellipse"], idx)
                        {
                            st.shape_kind = shapes[i];
                            if let Some(o) = selected.as_ref()
                                && let ObjectKind::Shape { rect, .. } = o.kind
                            {
                                st.replace_selected(Object {
                                    kind: ObjectKind::Shape {
                                        rect,
                                        shape: shapes[i],
                                    },
                                    ..o.clone()
                                });
                            }
                        }
                        ui.end_row();
                    }
                    if is_arrow || is_shape {
                        ui.label("Outline");
                        let mut outline = s.outline.is_some();
                        if toggle(ui, "Outline", &mut outline) {
                            s.outline = outline.then_some(sc_core::Color::WHITE);
                        }
                        ui.end_row();
                    }
                    ui.label("Shadow");
                    toggle(ui, "Shadow", &mut s.shadow);
                    ui.end_row();
                });
            if s != style {
                st.set_style(s, merge);
            }
        }

        ui.add_space(12.0);
        ui.separator();
        heading(ui, "Layers");
        let objects: Vec<Object> = st.doc().objects.iter().rev().cloned().collect();
        if objects.is_empty() {
            ui.label(egui::RichText::new("No annotations yet").color(t.text_muted));
        }
        let selected_id = st.selected().map(|o| o.id);
        for o in objects {
            let (row, resp) =
                ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
            let label = layer_label(&o);
            resp.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::Role::ListBoxOption,
                    true,
                    selected_id == Some(o.id),
                    &label,
                )
            });
            let on = selected_id == Some(o.id);
            if on {
                ui.painter()
                    .rect_filled(row, CornerRadius::same(6), t.accent.gamma_multiply(0.22));
            } else if resp.hovered() {
                ui.painter()
                    .rect_filled(row, CornerRadius::same(6), t.surface_2);
            }
            let fg = if o.hidden { t.text_muted } else { t.text };
            paint_icon(
                ui.painter(),
                Rect::from_center_size(pos2(row.left() + 16.0, row.center().y), Vec2::splat(14.0)),
                kind_icon(&o.kind),
                fg,
            );
            ui.painter().text(
                pos2(row.left() + 34.0, row.center().y),
                egui::Align2::LEFT_CENTER,
                &label,
                egui::FontId::proportional(13.0),
                fg,
            );
            let eye =
                Rect::from_center_size(pos2(row.right() - 16.0, row.center().y), Vec2::splat(24.0));
            let eye_resp = ui.interact(eye, ui.scope_id().with(("eye", o.id.0)), Sense::click());
            paint_icon(
                ui.painter(),
                eye.shrink(5.0),
                if o.hidden { Icon::EyeOff } else { Icon::Eye },
                t.text_muted,
            );
            if eye_resp
                .on_hover_text(if o.hidden { "Show" } else { "Hide" })
                .clicked()
            {
                st.toggle_hidden(o.id);
            } else if resp.clicked() {
                st.select(Some(o.id));
            }
        }
    }

    #[allow(clippy::too_many_lines)] // input, then painting, in frame order
    fn canvas(&mut self, ui: &mut Ui) {
        let t = *theme::tokens(ui.ctx().theme());
        let area = ui.max_rect();
        let Some(open) = &mut self.open else { return };
        let shown = view::rect(open.state.shown_rect());
        let ppp = ui.ctx().pixels_per_point();
        let mut m = self.view.mapping(area, shown, ppp);
        let resp = ui.interact(area, ui.scope_id().with("canvas"), Sense::click_and_drag());

        // Zoom (Ctrl+wheel, pinch) and scroll-to-pan.
        if resp.hovered() {
            let (zoom, scroll, hover) = ui.input(|i| {
                (
                    i.zoom_delta(),
                    i.smooth_scroll_delta(),
                    i.pointer.hover_pos(),
                )
            });
            if (zoom - 1.0).abs() > f32::EPSILON
                && let Some(h) = hover
            {
                self.view.zoom_at(&m, zoom, h);
            } else if scroll != Vec2::ZERO {
                self.view.pan_by(scroll);
            }
            m = self.view.mapping(area, shown, ppp);
        }

        // Pointer: Space+drag or middle-drag pans; otherwise the tool handles it.
        let (pressed, released, space, latest) = ui.input(|i| {
            (
                i.pointer.primary_pressed(),
                i.pointer.primary_released(),
                i.key_down(Key::Space),
                i.pointer.latest_pos(),
            )
        });
        let panning = resp.dragged_by(PointerButton::Middle)
            || (space && resp.dragged_by(PointerButton::Primary));
        if panning {
            self.view.pan_by(resp.drag_delta());
            m = self.view.mapping(area, shown, ppp);
        } else if !space {
            let doc_at = |p: Pos2| view::point(m.to_doc(p));
            if pressed
                && resp.hovered()
                && let Some(p) = ui.input(|i| i.pointer.press_origin())
            {
                open.state.pointer_down(doc_at(p), m.px());
            }
            if resp.dragged_by(PointerButton::Primary)
                && let Some(p) = latest
            {
                open.state.pointer_drag(doc_at(p), m.px());
            }
            if released {
                open.state.pointer_up();
            }
            if resp.double_clicked()
                && let Some(p) = latest
            {
                open.state.double_click(doc_at(p), m.px());
            }
        }
        self.mapping = Some(m);
        if space || panning {
            ui.ctx().set_cursor_icon(if panning {
                egui::CursorIcon::Grabbing
            } else {
                egui::CursorIcon::Grab
            });
        } else if matches!(open.state.tool(), Tool::Arrow | Tool::Shape | Tool::Crop)
            && resp.hovered()
        {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
        } else if open.state.tool() == Tool::Text && resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
        }

        // Paint: backdrop, image, annotations, selection, crop.
        let painter = ui.painter_at(area);
        let img_rect = m.rect_to_screen(shown);
        let shadow = egui::Shadow {
            offset: [0, 6],
            blur: 24,
            spread: 0,
            color: Color32::from_black_alpha(if ui.ctx().theme() == egui::Theme::Dark {
                140
            } else {
                50
            }),
        };
        painter.add(shadow.as_shape(img_rect, CornerRadius::same(2)));
        let canvas_size = open.state.doc().canvas;
        #[allow(clippy::cast_precision_loss)]
        let (cw, ch) = (canvas_size.width as f32, canvas_size.height as f32);
        let uv = Rect::from_min_max(
            pos2(shown.min.x / cw, shown.min.y / ch),
            pos2(shown.max.x / cw, shown.max.y / ch),
        );
        painter.image(open.base.id(), img_rect, uv, Color32::WHITE);
        // Slider drags change the selection without a canvas gesture; treat it as active then.
        let active = open.state.active_object().or_else(|| {
            ui.input(|i| i.pointer.any_down())
                .then(|| open.state.selected().map(|o| o.id))
                .flatten()
        });
        if let Some(pixels) = &open.pixels {
            refresh_layers(
                &mut self.layers,
                ui.ctx(),
                &open.state,
                pixels,
                &self.fonts,
                layer_scale(m.physical_zoom()),
                active,
            );
        }
        for layer in [&self.layers.static_layer, &self.layers.active]
            .into_iter()
            .flatten()
        {
            painter.with_clip_rect(img_rect.intersect(area)).image(
                layer.texture.id(),
                m.rect_to_screen(layer.area),
                Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }

        if open.state.tool() == Tool::Crop {
            let keep = open
                .state
                .crop_draft()
                .map_or(img_rect, |r| m.rect_to_screen(view::rect(r)));
            let dim = Color32::from_black_alpha(140);
            for r in [
                Rect::from_min_max(img_rect.min, pos2(img_rect.max.x, keep.min.y)),
                Rect::from_min_max(pos2(img_rect.min.x, keep.max.y), img_rect.max),
                Rect::from_min_max(
                    pos2(img_rect.min.x, keep.min.y),
                    pos2(keep.min.x, keep.max.y),
                ),
                Rect::from_min_max(
                    pos2(keep.max.x, keep.min.y),
                    pos2(img_rect.max.x, keep.max.y),
                ),
            ] {
                if r.is_positive() {
                    painter.rect_filled(r, CornerRadius::ZERO, dim);
                }
            }
            if open.state.crop_draft().is_some() {
                painter.rect_stroke(
                    keep,
                    CornerRadius::ZERO,
                    Stroke::new(1.5, Color32::WHITE),
                    StrokeKind::Outside,
                );
            }
        }

        if let Some(o) = open.state.selected() {
            let tight = m
                .rect_to_screen(view::rect(o.bounds()))
                .expand(o.style.stroke_width * m.zoom / 2.0 + 3.0);
            let handles = state::handles(o);
            let is_line = handles.iter().any(|(h, _)| matches!(h, Handle::Start));
            if !is_line {
                painter.rect_stroke(
                    tight,
                    CornerRadius::ZERO,
                    Stroke::new(1.0, t.accent),
                    StrokeKind::Middle,
                );
            }
            for (h, at) in handles {
                let c = m.to_screen(view::pos(at));
                if matches!(h, Handle::Box { .. }) {
                    let r = Rect::from_center_size(c, Vec2::splat(8.0));
                    painter.rect_filled(r, CornerRadius::same(1), Color32::WHITE);
                    painter.rect_stroke(
                        r,
                        CornerRadius::same(1),
                        Stroke::new(1.5, t.accent),
                        StrokeKind::Middle,
                    );
                } else {
                    painter.circle_filled(c, 5.0, Color32::WHITE);
                    painter.circle_stroke(c, 5.0, Stroke::new(1.5, t.accent));
                }
            }
        }

        self.text_overlay(ui, &m);

        if let Some((msg, at)) = &self.status {
            if at.elapsed() < STATUS_TTL {
                let galley =
                    painter.layout_no_wrap(msg.clone(), egui::FontId::proportional(13.0), t.text);
                let r = Rect::from_min_size(
                    pos2(
                        area.left() + 16.0,
                        area.bottom() - 16.0 - galley.size().y - 10.0,
                    ),
                    galley.size() + vec2(20.0, 10.0),
                );
                painter.rect_filled(r, CornerRadius::same(6), t.surface_2);
                painter.rect_stroke(
                    r,
                    CornerRadius::same(6),
                    Stroke::new(1.0, t.border),
                    StrokeKind::Inside,
                );
                painter.galley(r.min + vec2(10.0, 5.0), galley, t.text);
                ui.ctx()
                    .request_repaint_after(STATUS_TTL.saturating_sub(at.elapsed()));
            } else {
                self.status = None;
            }
        }
    }

    /// The inline text box for the text being typed.
    fn text_overlay(&mut self, ui: &mut Ui, m: &Mapping) {
        let Some(open) = &mut self.open else { return };
        let Some((style, text, rect)) = open
            .state
            .text_edit()
            .map(|t| (t.style.clone(), t.text.clone(), t.rect))
        else {
            self.focused_text = None;
            return;
        };
        let pad = if style.fill.a > 0 {
            sc_render::TEXT_PADDING
        } else {
            0.0
        };
        let (_, h) = open.state.measure(&style, &text, rect.width);
        let doc_rect = egui::Rect::from_min_size(
            pos2(rect.x, rect.y),
            vec2(rect.width, h.max(style.font_size)),
        );
        let r = m.rect_to_screen(doc_rect);
        if style.fill.a > 0 {
            ui.painter()
                .rect_filled(r, CornerRadius::same(6), c32(style.fill));
        }
        ui.painter().rect_stroke(
            r.expand(2.0),
            CornerRadius::same(2),
            Stroke::new(1.0, theme::tokens(ui.ctx().theme()).accent),
            StrokeKind::Outside,
        );
        // Type in the same font file the renderer uses, so glyphs and line breaks match.
        let family = text_family(ui.ctx(), &self.fonts, &mut self.egui_fonts, &style);
        let font = egui::FontId::new((style.font_size * m.zoom).max(4.0), family);
        #[allow(clippy::cast_possible_truncation)] // clamped to i8's range
        let margin = (pad * m.zoom).round().clamp(0.0, 127.0) as i8;
        let Some(te) = open.state.text_edit_mut() else {
            return;
        };
        let edit = egui::TextEdit::multiline(&mut te.text)
            .font(font)
            .text_color(c32(style.stroke))
            .frame(egui::Frame::NONE)
            .margin(egui::Margin::same(margin))
            .desired_width(r.width())
            .desired_rows(1);
        let id = te.id;
        let resp = ui.put(r, edit);
        ui.ctx()
            .accesskit_node_builder(resp.id, |b| b.set_label("Annotation text"));
        if self.focused_text != Some(id) {
            self.focused_text = Some(id);
            self.focus_settling = true;
        }
        if self.focus_settling {
            // The click that opened the box ends on the canvas, and egui moves focus away
            // on that release; keep claiming focus until the click is over.
            resp.request_focus();
            if !ui.input(|i| i.pointer.any_down() || i.pointer.any_released()) {
                self.focus_settling = false;
            }
        } else if resp.lost_focus() {
            open.state.commit_text();
            self.focused_text = None;
        }
    }
}

/// A grid row: label, slider and its value. Returns true while the slider is being dragged.
fn slider_row(
    ui: &mut Ui,
    label: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    suffix: &str,
) -> bool {
    let name = ui.label(label);
    let dragged = ui
        .horizontal(|ui| {
            let r = ui
                .add(
                    egui::Slider::new(value, range)
                        .step_by(1.0)
                        .show_value(false)
                        .trailing_fill(true),
                )
                .labelled_by(name.id);
            ui.label(format!("{value:.0}{suffix}"));
            r.dragged()
        })
        .inner;
    ui.end_row();
    dragged
}

/// The egui font family holding the same font file `sc-render` uses for `style`. A font is
/// registered with egui the first time it is needed and is usable from the next frame; until
/// then the default proportional font stands in.
fn text_family(
    ctx: &egui::Context,
    fonts: &FontBook,
    registered: &mut std::collections::HashSet<String>,
    style: &Style,
) -> egui::FontFamily {
    let name = fonts.font_name(&style.font_family, style.bold);
    let family = egui::FontFamily::Name(name.as_str().into());
    if !registered.contains(&name) {
        // Copy the font only once, the first time it is needed.
        let (_, bytes) = fonts.font_file(&style.font_family, style.bold);
        registered.insert(name.clone());
        ctx.add_font(egui::epaint::text::FontInsert::new(
            &name,
            egui::FontData::from_owned(bytes),
            vec![egui::epaint::text::InsertFontFamily {
                family: family.clone(),
                priority: egui::epaint::text::FontPriority::Highest,
            }],
        ));
    }
    if ctx.fonts(|f| f.families().contains(&family)) {
        family
    } else {
        egui::FontFamily::Proportional
    }
}

/// Layer resolution, in output pixels per document pixel: screen resolution when zoomed out
/// (rounded up to 1/32 so window resizes do not re-render every frame), never above 1:1.
fn layer_scale(physical_zoom: f32) -> f32 {
    ((physical_zoom * 32.0).ceil() / 32.0).clamp(1.0 / 32.0, 1.0)
}

/// Re-renders whichever layers are out of date; see [`Layers`].
fn refresh_layers(
    layers: &mut Layers,
    ctx: &egui::Context,
    st: &EditorState,
    pixels: &sc_render::Pixmap,
    fonts: &FontBook,
    scale: f32,
    active: Option<sc_core::ObjectId>,
) {
    let skip = st.text_edit().map(|t| t.id);
    let doc = st.doc();
    let (w, h) = (doc.canvas.width, doc.canvas.height);
    let scale_key = scale.to_bits();
    let in_static = |o: &Object| !o.hidden && Some(o.id) != skip && Some(o.id) != active;

    let fresh = layers.static_key.as_ref().is_some_and(|(objs, k)| {
        *k == scale_key && objs.iter().eq(doc.objects.iter().filter(|o| in_static(o)))
    });
    if !fresh {
        let objs: Vec<Object> = doc
            .objects
            .iter()
            .filter(|o| in_static(o))
            .cloned()
            .collect();
        let area = objs
            .iter()
            .map(sc_render::paint_bounds)
            .reduce(|a, b| a.union(&b))
            .and_then(|r| PixelRect::covering(r, w, h));
        let old = layers.static_layer.take();
        layers.static_layer = area.and_then(|a| {
            let pm = sc_render::render_region(doc, pixels, a, scale, fonts, &in_static)?;
            upload(ctx, "editor-static", old, &pm, a, scale)
        });
        layers.static_key = Some((objs, scale_key));
    }

    let Some(o) = active.and_then(|id| doc.object(id)).filter(|o| !o.hidden) else {
        layers.active = None;
        layers.active_key = None;
        return;
    };
    let key = (st.revision(), scale_key, o.id, skip);
    if layers.active_key == Some(key) {
        return;
    }
    // Everything overlapping the active object is drawn in z-order, so stacking and blend
    // modes stay right while it moves.
    let all = |x: &Object| !x.hidden && Some(x.id) != skip;
    let old = layers.active.take();
    layers.active = PixelRect::covering(sc_render::paint_bounds(o), w, h).and_then(|a| {
        let pm = sc_render::render_region(doc, pixels, a, scale, fonts, &all)?;
        upload(ctx, "editor-active", old, &pm, a, scale)
    });
    layers.active_key = Some(key);
}

/// Puts a rendered tile into a texture, reusing `old`'s texture when there is one.
fn upload(
    ctx: &egui::Context,
    name: &str,
    old: Option<Layer>,
    pm: &sc_render::Pixmap,
    area: PixelRect,
    scale: f32,
) -> Option<Layer> {
    let max = ctx.input(|i| i.max_texture_side);
    let size = [pm.width() as usize, pm.height() as usize];
    if size[0] > max || size[1] > max {
        tracing::warn!(
            ?area,
            max,
            "annotation layer exceeds the GPU texture limit; not drawn"
        );
        return None;
    }
    let image = ColorImage::from_rgba_premultiplied(size, pm.data());
    #[allow(clippy::cast_precision_loss)]
    // The tile's pixel size is rounded up, so it covers size / scale document pixels, a little
    // more than `area`; drawing it over exactly `area` would stretch it.
    let rect = Rect::from_min_size(
        pos2(area.x as f32, area.y as f32),
        vec2(pm.width() as f32 / scale, pm.height() as f32 / scale),
    );
    Some(match old {
        Some(mut l) => {
            l.texture.set(image, TextureOptions::LINEAR);
            l.area = rect;
            l
        }
        None => Layer {
            texture: ctx.load_texture(name, image, TextureOptions::LINEAR),
            area: rect,
        },
    })
}

/// The image as an egui texture, scaled down if it is larger than the GPU allows.
fn display_image(ctx: &egui::Context, img: &image::RgbaImage) -> ColorImage {
    let max = u32::try_from(ctx.input(|i| i.max_texture_side)).unwrap_or(u32::MAX);
    let (w, h) = img.dimensions();
    if w <= max && h <= max {
        return ColorImage::from_rgba_unmultiplied([w as usize, h as usize], img.as_raw());
    }
    let scale = f64::from(max) / f64::from(w.max(h));
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // scale < 1
    let (sw, sh) = (
        ((f64::from(w) * scale) as u32).max(1),
        ((f64::from(h) * scale) as u32).max(1),
    );
    tracing::info!(
        w,
        h,
        sw,
        sh,
        "image larger than the GPU texture limit; showing it scaled"
    );
    let small = image::imageops::resize(img, sw, sh, image::imageops::FilterType::Triangle);
    ColorImage::from_rgba_unmultiplied([sw as usize, sh as usize], small.as_raw())
}

/// One filmstrip thumbnail: 120 × 70, outlined when it is the open document.
fn film_tile(
    ui: &mut Ui,
    t: &theme::Tokens,
    image: Option<(&TextureHandle, f32)>,
    selected: bool,
    label: &str,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(120.0, 70.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, label));
    let resp = resp.on_hover_text(label);
    let fill = if resp.hovered() {
        t.border
    } else {
        t.surface_2
    };
    ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
    if let Some((tex, aspect)) = image {
        ui.painter().image(
            tex.id(),
            fit_rect(rect.shrink(3.0), aspect),
            Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    }
    if selected {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(6),
            Stroke::new(2.0, t.accent),
            StrokeKind::Inside,
        );
    }
    resp
}

/// The largest rect with `aspect` (w / h) centred in `r`.
fn fit_rect(r: Rect, aspect: f32) -> Rect {
    let size = if r.width() / r.height() > aspect {
        vec2(r.height() * aspect, r.height())
    } else {
        vec2(r.width(), r.width() / aspect)
    };
    Rect::from_center_size(r.center(), size)
}

/// A gentle bend for an arrow switched to "Curved": the control point is offset from the
/// midpoint by a fifth of the arrow's length, to its left.
fn bend(start: Point, end: Point) -> Point {
    let (dx, dy) = (end.x - start.x, end.y - start.y);
    let mid = Point::new(f32::midpoint(start.x, end.x), f32::midpoint(start.y, end.y));
    // The control sits twice as far out as the curve's midpoint.
    Point::new(mid.x + dy * 0.4, mid.y - dx * 0.4)
}

fn kind_name(kind: &ObjectKind) -> &'static str {
    match kind {
        ObjectKind::Arrow { .. } => "Arrow",
        ObjectKind::Line { .. } => "Line",
        ObjectKind::Shape {
            shape: ShapeKind::Ellipse,
            ..
        } => "Ellipse",
        ObjectKind::Shape { .. } => "Shape",
        ObjectKind::Text { .. } => "Text",
        ObjectKind::Callout { .. } => "Callout",
        ObjectKind::Step { .. } => "Step",
        ObjectKind::Highlight { .. } => "Highlight",
        ObjectKind::Blur { .. } => "Blur",
        ObjectKind::Spotlight { .. } => "Spotlight",
        ObjectKind::Magnify { .. } => "Magnify",
        ObjectKind::Pen { .. } => "Pen",
        ObjectKind::Image { .. } => "Image",
    }
}

fn kind_icon(kind: &ObjectKind) -> Icon {
    match kind {
        ObjectKind::Arrow { .. } | ObjectKind::Line { .. } => Icon::Arrow,
        ObjectKind::Text { .. } | ObjectKind::Callout { .. } => Icon::Text,
        _ => Icon::Shape,
    }
}

fn layer_label(o: &Object) -> String {
    let snippet = |s: &str| {
        let first = s.lines().next().unwrap_or("");
        let mut out: String = first.chars().take(24).collect();
        if first.chars().count() > 24 {
            out.push('…');
        }
        out
    };
    match &o.kind {
        ObjectKind::Text { text, .. } | ObjectKind::Callout { text, .. } => {
            format!("{}: {}", kind_name(&o.kind), snippet(text))
        }
        ObjectKind::Step { value, .. } => format!("Step {value}"),
        k => kind_name(k).to_owned(),
    }
}

#[cfg(test)]
mod tests;
