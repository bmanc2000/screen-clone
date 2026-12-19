//! The image editor window: top bar, tool rail, canvas, properties panel and filmstrip.
//!
//! All editing logic lives in [`state::EditorState`]; this module turns egui input into calls on
//! it and paints the result. Annotations on the canvas are drawn by `sc-render` (the same code
//! that exports), into a texture laid over the base image, so the canvas matches the export.

pub mod state;
pub mod view;
mod widgets;

use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Color32, ColorImage, CornerRadius, Event, Key, KeyboardShortcut, Modifiers,
    PointerButton, Pos2, Rect, Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, Vec2,
    pos2, vec2,
};
use sc_core::{Document, LineCap, Object, ObjectKind, Point, ShapeKind, Size, Style};
use sc_render::{FontBook, PixelRect};

use crate::theme;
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

/// Something the editor asks the app to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    NewCapture,
    OpenLibrary,
    Copy,
    SaveAs,
    QuickExport,
}

/// What the app needs to export the current image.
#[derive(Debug, Clone)]
pub struct Export {
    pub doc: Document,
    pub image: Arc<image::RgbaImage>,
    /// File stem suggested for saving, e.g. `2026-12-19_10-04-31`.
    pub name: String,
}

struct OpenImage {
    state: EditorState,
    image: Arc<image::RgbaImage>,
    name: String,
    base: TextureHandle,
}

/// The annotation texture and the document area it covers.
struct Layer {
    texture: TextureHandle,
    area: Rect,
    key: (u64, Option<sc_core::ObjectId>),
}

/// The editor window's state.
pub struct Editor {
    open: Option<OpenImage>,
    fonts: FontBook,
    view: View,
    layer: Option<Layer>,
    /// Revision with no annotations to draw (so no layer), to skip re-checking.
    empty_layer_key: Option<(u64, Option<sc_core::ObjectId>)>,
    mapping: Option<Mapping>,
    status: Option<(String, Instant)>,
    title: String,
    /// The text box that has been given keyboard focus.
    focused_text: Option<sc_core::ObjectId>,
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
            layer: None,
            empty_layer_key: None,
            mapping: None,
            status: None,
            title: String::new(),
            focused_text: None,
        }
    }

    /// Opens `image` for editing, replacing whatever was open.
    pub fn open(&mut self, ctx: &egui::Context, image: image::RgbaImage, name: String) {
        let size = Size::new(image.width(), image.height());
        let base = ctx.load_texture(
            "editor-base",
            display_image(ctx, &image),
            TextureOptions::LINEAR,
        );
        let doc = Document::new(size);
        self.open = Some(OpenImage {
            state: EditorState::new(doc),
            image: Arc::new(image),
            name,
            base,
        });
        self.view = View::default();
        self.layer = None;
        self.empty_layer_key = None;
        self.focused_text = None;
    }

    #[cfg(test)]
    pub fn state(&self) -> Option<&EditorState> {
        self.open.as_ref().map(|o| &o.state)
    }

    /// The document to export, with any text being typed committed first.
    pub fn export(&mut self) -> Option<Export> {
        let measure = self.measurer();
        let open = self.open.as_mut()?;
        open.state.commit_text(&measure);
        Some(Export {
            doc: open.state.doc().clone(),
            image: Arc::clone(&open.image),
            name: open.name.clone(),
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

    fn measurer(&self) -> impl Fn(&Style, &str, f32) -> (f32, f32) + use<> {
        let fonts = self.fonts.clone();
        move |s: &Style, t: &str, w: f32| sc_render::measure_text(&fonts, s, t, w)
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
            .show(ui, |ui| self.filmstrip(ui));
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

        // Slider and canvas gestures merge edits only while the pointer is held.
        if !ui.input(|i| i.pointer.any_down())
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
        let measure = self.measurer();
        let typing = ui.ctx().egui_wants_keyboard_input();
        let shortcut = |m: Modifiers, k: Key| KeyboardShortcut::new(m, k);
        let ctrl_shift = Modifiers::COMMAND | Modifiers::SHIFT;
        ui.input_mut(|i| {
            if i.consume_shortcut(&shortcut(ctrl_shift, Key::S)) {
                actions.push(Action::SaveAs);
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
                st.redo(&measure);
            }
            if i.consume_shortcut(&shortcut(Modifiers::COMMAND, Key::Z)) {
                st.undo(&measure);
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
                    st.set_tool(tool, &measure);
                }
            }
            if i.consume_key(Modifiers::NONE, Key::Delete)
                || i.consume_key(Modifiers::NONE, Key::Backspace)
            {
                st.delete_selected();
            }
            if i.consume_key(Modifiers::NONE, Key::Escape) {
                st.escape(&measure);
            }
            if i.consume_key(Modifiers::NONE, Key::Enter) {
                st.apply_crop();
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

    fn top_bar(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let measure = self.measurer();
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
                    st.undo(&measure);
                }
                if ui
                    .add_enabled_ui(st.can_redo(), |ui| {
                        icon_button(ui, Icon::Redo, "Redo (Ctrl+Y)", 32.0, false)
                    })
                    .inner
                    .clicked()
                {
                    st.redo(&measure);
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
                    if icon_text_button(ui, Icon::Save, "Save as", false)
                        .on_hover_text("Ctrl+Shift+S")
                        .clicked()
                    {
                        actions.push(Action::SaveAs);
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
        let measure = self.measurer();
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
                    open.state.set_tool(tool, &measure);
                }
            }
        });
    }

    fn filmstrip(&mut self, ui: &mut Ui) {
        let t = *theme::tokens(ui.ctx().theme());
        let Some(open) = &self.open else { return };
        ui.horizontal_centered(|ui| {
            ui.vertical(|ui| {
                ui.add_space(14.0);
                ui.label(egui::RichText::new("Recent").strong().color(t.text));
                ui.label(egui::RichText::new("1 capture").small().color(t.text_muted));
            });
            ui.add_space(24.0);
            let (rect, _) = ui.allocate_exact_size(vec2(120.0, 70.0), Sense::hover());
            let img = open.image.as_ref();
            #[allow(clippy::cast_precision_loss)]
            let aspect = img.width() as f32 / img.height().max(1) as f32;
            let thumb = fit_rect(rect.shrink(3.0), aspect);
            ui.painter()
                .rect_filled(rect, CornerRadius::same(6), t.surface_2);
            ui.painter().image(
                open.base.id(),
                thumb,
                Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                Color32::WHITE,
            );
            ui.painter().rect_stroke(
                rect,
                CornerRadius::same(6),
                Stroke::new(2.0, t.accent),
                StrokeKind::Inside,
            );
            ui.add_space(16.0);
            ui.label(
                egui::RichText::new(
                    "The capture library and filmstrip arrive in milestones M3 and M4.",
                )
                .color(t.text_muted),
            );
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
        let measure = self.measurer();
        let t = *theme::tokens(ui.ctx().theme());
        let area = ui.max_rect();
        let Some(open) = &mut self.open else { return };
        let shown = view::rect(open.state.shown_rect());
        let mut m = self.view.mapping(area, shown);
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
            m = self.view.mapping(area, shown);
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
            m = self.view.mapping(area, shown);
        } else if !space {
            let doc_at = |p: Pos2| view::point(m.to_doc(p));
            if pressed
                && resp.hovered()
                && let Some(p) = ui.input(|i| i.pointer.press_origin())
            {
                open.state.pointer_down(doc_at(p), m.px(), &measure);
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
        refresh_layer(
            &mut self.layer,
            &mut self.empty_layer_key,
            ui.ctx(),
            &open.state,
            &self.fonts,
        );
        if let Some(layer) = &self.layer {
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
        let measure = self.measurer();
        let Some(open) = &mut self.open else { return };
        let Some(te) = open.state.text_edit_mut() else {
            self.focused_text = None;
            return;
        };
        let pad = if te.style.fill.a > 0 {
            sc_render::TEXT_PADDING
        } else {
            0.0
        };
        let (_, h) = measure(&te.style, &te.text, te.rect.width);
        let doc_rect = egui::Rect::from_min_size(
            pos2(te.rect.x, te.rect.y),
            vec2(te.rect.width, h.max(te.style.font_size)),
        );
        let r = m.rect_to_screen(doc_rect);
        if te.style.fill.a > 0 {
            ui.painter()
                .rect_filled(r, CornerRadius::same(6), c32(te.style.fill));
        }
        ui.painter().rect_stroke(
            r.expand(2.0),
            CornerRadius::same(2),
            Stroke::new(1.0, theme::tokens(ui.ctx().theme()).accent),
            StrokeKind::Outside,
        );
        let font = egui::FontId::proportional((te.style.font_size * m.zoom).max(4.0));
        #[allow(clippy::cast_possible_truncation)] // clamped to i8's range
        let margin = (pad * m.zoom).round().clamp(0.0, 127.0) as i8;
        let edit = egui::TextEdit::multiline(&mut te.text)
            .font(font)
            .text_color(c32(te.style.stroke))
            .frame(egui::Frame::NONE)
            .margin(egui::Margin::same(margin))
            .desired_width(r.width())
            .desired_rows(1);
        let id = te.id;
        let resp = ui.put(r, edit);
        if self.focused_text != Some(id) {
            resp.request_focus();
            self.focused_text = Some(id);
        } else if resp.lost_focus() {
            open.state.commit_text(&measure);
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

/// Renders the annotation layer again when the document or the text being edited changed.
fn refresh_layer(
    layer: &mut Option<Layer>,
    empty_key: &mut Option<(u64, Option<sc_core::ObjectId>)>,
    ctx: &egui::Context,
    st: &EditorState,
    fonts: &FontBook,
) {
    let skip = st.text_edit().map(|t| t.id);
    let key = (st.revision(), skip);
    if layer.as_ref().is_some_and(|l| l.key == key) || *empty_key == Some(key) {
        return;
    }
    let doc = st.doc();
    let covered = doc
        .objects
        .iter()
        .filter(|o| !o.hidden && Some(o.id) != skip)
        .map(sc_render::paint_bounds)
        .reduce(|a, b| a.union(&b));
    let area = covered.and_then(|r| PixelRect::covering(r, doc.canvas.width, doc.canvas.height));
    let Some(area) = area else {
        *layer = None;
        *empty_key = Some(key);
        return;
    };
    let max = ctx.input(|i| i.max_texture_side);
    if area.width as usize > max || area.height as usize > max {
        tracing::warn!(
            ?area,
            max,
            "annotation layer exceeds the GPU texture limit; not drawn"
        );
        *layer = None;
        *empty_key = Some(key);
        return;
    }
    let Some(pm) = sc_render::render_annotations(doc, area, fonts, skip) else {
        return;
    };
    let image =
        ColorImage::from_rgba_premultiplied([area.width as usize, area.height as usize], pm.data());
    #[allow(clippy::cast_precision_loss)]
    let rect = Rect::from_min_size(
        pos2(area.x as f32, area.y as f32),
        vec2(area.width as f32, area.height as f32),
    );
    match layer {
        Some(l) => {
            l.texture.set(image, TextureOptions::LINEAR);
            l.area = rect;
            l.key = key;
        }
        None => {
            *layer = Some(Layer {
                texture: ctx.load_texture("editor-layer", image, TextureOptions::LINEAR),
                area: rect,
                key,
            });
        }
    }
    *empty_key = None;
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
