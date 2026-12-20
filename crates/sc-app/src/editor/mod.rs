//! The image editor window: top bar, tool rail, canvas, properties panel and filmstrip.
//!
//! All editing logic lives in [`state::EditorState`]; this module turns egui input into calls on
//! it and paints the result. Annotations on the canvas are drawn by `sc-render` (the same code
//! that exports), into a texture laid over the base image, so the canvas matches the export.

mod canvas;
mod frame;
mod icons;
mod properties;
pub mod state;
pub mod view;
pub mod widgets;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Color32, ColorImage, CornerRadius, Event, Key, KeyboardShortcut, Modifiers, Pos2, Rect,
    Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, pos2, vec2,
};
use sc_core::{Document, Object, Style};
use sc_render::FontBook;

use crate::theme;
use crate::thumbs::Thumbnails;
use state::{EditorState, Tool};
use view::{Mapping, View};
use widgets::{Icon, icon_button, icon_text_button};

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
    /// Redactions computed from `pixels`, kept between renders.
    patches: sc_render::Patches,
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
    static_key: Option<(Vec<Object>, Vec<Object>, u32)>,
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
    /// The Image size and effects window is open.
    frame_open: bool,
    /// The canvas preview of the document's effects.
    frame_preview: Option<frame::FramePreview>,
    /// Saved styles per tool, and where they are saved (`None` in tests: never written).
    presets: crate::presets::Presets,
    presets_path: Option<PathBuf>,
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
            frame_open: false,
            frame_preview: None,
            presets: crate::presets::Presets::default(),
            presets_path: None,
        }
    }

    /// Uses `presets`, saving changes to `path`.
    pub fn set_presets(&mut self, presets: crate::presets::Presets, path: Option<PathBuf>) {
        self.presets = presets;
        self.presets_path = path;
    }

    #[cfg(test)]
    pub fn presets(&self) -> &crate::presets::Presets {
        &self.presets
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
            patches: sc_render::Patches::default(),
            name,
            generation: self.generation,
            base,
        });
        self.view = View::default();
        self.layers = Layers::default();
        self.frame_preview = None;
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
        self.frame_window(ui.ctx());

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
            if i.consume_shortcut(&shortcut(Modifiers::COMMAND | Modifiers::ALT, Key::I)) {
                self.frame_open = !self.frame_open;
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
                if let Some(key) = Key::from_name(&tool.shortcut().to_string())
                    && i.consume_key(Modifiers::NONE, key)
                {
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
                let v = open.state.doc().output_size();
                ui.label(
                    egui::RichText::new(format!("{} × {} px", v.width, v.height))
                        .color(theme::tokens(ui.ctx().theme()).text_muted),
                );
                if icon_button(
                    ui,
                    Icon::Effects,
                    "Image size and effects (Ctrl+Alt+I)",
                    32.0,
                    self.frame_open,
                )
                .clicked()
                {
                    self.frame_open = !self.frame_open;
                }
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
        egui::ScrollArea::vertical()
            .id_salt("tool-rail")
            .show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    for tool in Tool::ALL {
                        let icon = tool_icon(tool);
                        let label = format!("{} ({})", tool.label(), tool.shortcut());
                        if icon_button(ui, icon, &label, 36.0, open.state.tool() == tool).clicked()
                        {
                            open.state.set_tool(tool);
                        }
                    }
                });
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
}

/// The rail icon for `tool`.
pub fn tool_icon(tool: Tool) -> Icon {
    match tool {
        Tool::Select => Icon::Select,
        Tool::Arrow => Icon::Arrow,
        Tool::Shape => Icon::Shape,
        Tool::Text => Icon::Text,
        Tool::Callout => Icon::Callout,
        Tool::Step => Icon::Step,
        Tool::Highlight => Icon::Highlight,
        Tool::Blur => Icon::Blur,
        Tool::Spotlight => Icon::Spotlight,
        Tool::Magnify => Icon::Magnify,
        Tool::Pen => Icon::Pen,
        Tool::Crop => Icon::Crop,
        Tool::Picker => Icon::Picker,
    }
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

#[cfg(test)]
mod tests;
