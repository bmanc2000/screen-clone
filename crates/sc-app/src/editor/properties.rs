//! The properties panel: style controls for the selection or tool, and the layers list.

use eframe::egui::{self, CornerRadius, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};
use sc_core::{LineCap, Object, ObjectKind, Point, ShapeKind};

use super::state::{PRESETS, SWATCHES, Tool};
use super::widgets::{Icon, paint_icon, segmented, swatch, toggle};
use super::{Editor, c32, same_rgb};
use crate::theme;

impl Editor {
    #[allow(clippy::too_many_lines)] // one panel, top to bottom
    pub(super) fn properties(&mut self, ui: &mut Ui) {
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
