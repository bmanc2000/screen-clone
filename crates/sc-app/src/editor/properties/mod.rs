//! The properties panel: style and tool options for the selection or tool, and the layers
//! list.

mod layers;
mod options;

use eframe::egui::{self, CornerRadius, Sense, Stroke, StrokeKind, Ui, vec2};
use sc_core::{LineCap, Object, ObjectKind, Point, StyleSlot};

use super::state::{EditorState, PRESETS, SWATCHES, Tool};
use super::widgets::{Icon, paint_icon, segmented, swatch, toggle};
use super::{Editor, c32, same_rgb};
use crate::theme::{self, Tokens};

/// A muted section heading.
fn heading(ui: &mut Ui, t: &Tokens, s: &str) {
    ui.add_space(10.0);
    ui.label(egui::RichText::new(s).color(t.text_muted));
    ui.add_space(4.0);
}

impl Editor {
    pub(super) fn properties(&mut self, ui: &mut Ui) {
        let t = *theme::tokens(ui.ctx().theme());
        let Some(open) = &mut self.open else { return };
        let st = &mut open.state;
        let selected = st.selected().cloned();
        ui.horizontal(|ui| {
            let title = selected.as_ref().map_or_else(
                || st.tool().label().to_owned(),
                |o| layers::kind_name(&o.kind).to_owned(),
            );
            ui.label(egui::RichText::new(title).strong().size(16.0).color(t.text));
            if let Some(o) = &selected {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let note = if o.locked { "Locked" } else { "1 selected" };
                    ui.label(egui::RichText::new(note).color(t.text_muted));
                });
            }
        });

        if st.tool() == Tool::Crop {
            crop_section(ui, &t, st);
        } else if st.tool() == Tool::Picker {
            heading(ui, &t, "Colour picker");
            ui.label("Click the image to take a colour into the current style.");
        } else if let Some(slot) = st.current_slot() {
            ui.add_enabled_ui(!selected.as_ref().is_some_and(|o| o.locked), |ui| {
                options::section(ui, &t, st, slot);
                style_section(ui, &t, st, slot, selected.as_ref());
            });
        }

        ui.add_space(12.0);
        ui.separator();
        heading(ui, &t, "Layers");
        layers::list(ui, &t, st);
    }
}

fn crop_section(ui: &mut Ui, t: &Tokens, st: &mut EditorState) {
    heading(ui, t, "Crop");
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
}

/// Which style controls a slot shows.
#[allow(clippy::struct_excessive_bools)]
struct Controls {
    presets: bool,
    colour: Option<&'static str>,
    fill: Option<&'static str>,
    width: Option<&'static str>,
    size: bool,
    opacity: bool,
    outline: Option<&'static str>,
    shadow: bool,
}

fn controls(slot: StyleSlot) -> Controls {
    let none = Controls {
        presets: false,
        colour: None,
        fill: None,
        width: None,
        size: false,
        opacity: false,
        outline: None,
        shadow: false,
    };
    match slot {
        StyleSlot::Arrow | StyleSlot::Shape | StyleSlot::Pen => Controls {
            presets: slot != StyleSlot::Pen,
            colour: Some("Style"),
            fill: (slot == StyleSlot::Shape).then_some("Fill"),
            width: Some("Width"),
            opacity: true,
            outline: Some("Outline"),
            shadow: true,
            ..none
        },
        StyleSlot::Text => Controls {
            colour: Some("Text colour"),
            fill: Some("Background"),
            size: true,
            opacity: true,
            shadow: true,
            ..none
        },
        StyleSlot::Callout => Controls {
            colour: Some("Text colour"),
            fill: Some("Bubble"),
            size: true,
            outline: Some("Edge"),
            shadow: true,
            ..none
        },
        StyleSlot::Step => Controls {
            colour: Some("Badge colour"),
            size: true,
            outline: Some("Outline"),
            shadow: true,
            ..none
        },
        StyleSlot::Highlight => Controls {
            colour: Some("Colour"),
            opacity: true,
            ..none
        },
        StyleSlot::Magnify => Controls {
            colour: Some("Rim colour"),
            width: Some("Rim"),
            shadow: true,
            ..none
        },
        StyleSlot::Blur | StyleSlot::Spotlight => none,
    }
}

#[allow(clippy::too_many_lines)] // one section, top to bottom
fn style_section(
    ui: &mut Ui,
    t: &Tokens,
    st: &mut EditorState,
    slot: StyleSlot,
    selected: Option<&Object>,
) {
    let Some(style) = st.current_style() else {
        return;
    };
    let c = controls(slot);
    let mut s = style.clone();
    let mut merge = false;
    if c.presets {
        ui.add_space(8.0);
        ui.label(egui::RichText::new("Presets").color(t.text_muted));
        ui.horizontal(|ui| {
            for (i, (color, width)) in PRESETS.iter().enumerate() {
                let on = same_rgb(s.stroke, *color) && (s.stroke_width - width).abs() < 0.01;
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
    if let Some(label) = c.colour {
        heading(ui, t, label);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            for col in SWATCHES {
                if swatch(
                    ui,
                    Some(c32(col)),
                    &col.to_string(),
                    same_rgb(s.stroke, col),
                )
                .clicked()
                {
                    s.stroke = col;
                }
            }
        });
    }
    if let Some(label) = c.fill {
        heading(ui, t, label);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            if swatch(ui, None, "No fill", s.fill.a == 0).clicked() {
                s.fill = sc_core::Color::TRANSPARENT;
            }
            for col in SWATCHES {
                let on = s.fill.a > 0 && same_rgb(s.fill, col);
                if swatch(ui, Some(c32(col)), &format!("Fill {col}"), on).clicked() {
                    // Shapes get a translucent fill so what is under stays readable.
                    s.fill = if slot == StyleSlot::Shape {
                        sc_core::Color { a: 80, ..col }
                    } else {
                        col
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
            if c.size {
                merge |= slider_row(ui, "Size", &mut s.font_size, 8.0..=96.0, " px");
                ui.label("Bold");
                toggle(ui, "Bold", &mut s.bold);
                ui.end_row();
            }
            if let Some(label) = c.width {
                merge |= slider_row(ui, label, &mut s.stroke_width, 1.0..=24.0, " px");
            }
            if c.opacity {
                let mut pct = s.opacity * 100.0;
                merge |= slider_row(ui, "Opacity", &mut pct, 10.0..=100.0, "%");
                s.opacity = pct / 100.0;
            }
            if slot == StyleSlot::Arrow {
                arrow_rows(ui, st, &mut s, selected);
            }
            if let Some(label) = c.outline {
                ui.label(label);
                let mut outline = s.outline.is_some();
                if toggle(ui, label, &mut outline) {
                    s.outline = outline.then(|| {
                        if slot == StyleSlot::Callout {
                            slot.default_style()
                                .outline
                                .unwrap_or(sc_core::Color::WHITE)
                        } else {
                            sc_core::Color::WHITE
                        }
                    });
                }
                ui.end_row();
            }
            if c.shadow {
                ui.label("Shadow");
                toggle(ui, "Shadow", &mut s.shadow);
                ui.end_row();
            }
        });
    if s != style {
        st.set_style(s, merge);
    }
}

/// The arrow's straight/curved switch (when one is selected) and its heads.
fn arrow_rows(
    ui: &mut Ui,
    st: &mut EditorState,
    s: &mut sc_core::Style,
    selected: Option<&Object>,
) {
    if let Some(o) = selected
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

/// A grid row: label, slider and its value. Returns true while the slider is being dragged.
pub(super) fn slider_row(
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

/// A gentle bend for an arrow switched to "Curved": the control point is offset from the
/// midpoint by a fifth of the arrow's length, to its left.
fn bend(start: Point, end: Point) -> Point {
    let (dx, dy) = (end.x - start.x, end.y - start.y);
    let mid = Point::new(f32::midpoint(start.x, end.x), f32::midpoint(start.y, end.y));
    // The control sits twice as far out as the curve's midpoint.
    Point::new(mid.x + dy * 0.4, mid.y - dx * 0.4)
}
