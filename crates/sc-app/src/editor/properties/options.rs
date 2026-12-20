//! Tool options that shape the object rather than its style: shape kind, step sequence, blur
//! mode and strength, spotlight darkness, magnifier zoom and lens.

use eframe::egui::{self, Ui};
use sc_core::{ShapeKind, StepSequence, StyleSlot};

use super::{heading, slider_row};
use crate::editor::state::{BLUR_RANGE, EditorState, ZOOM_RANGE};
use crate::editor::widgets::segmented;
use crate::theme::Tokens;

/// What the user is told about redaction, next to the blur controls.
pub const REDACTION_NOTE: &str = "Hides what is under it in every copy, export and \
    thumbnail. The capture's .scln file keeps the original pixels so the blur stays \
    editable: share exports, not the .scln file.";

pub fn section(ui: &mut Ui, t: &Tokens, st: &mut EditorState, slot: StyleSlot) {
    let mut o = st.current_options();
    let before = o;
    let mut merge = false;
    match slot {
        StyleSlot::Shape => {
            heading(ui, t, "Shape");
            let shapes = [
                ShapeKind::Rectangle,
                ShapeKind::RoundedRectangle,
                ShapeKind::Ellipse,
            ];
            let idx = shapes.iter().position(|k| *k == o.shape).unwrap_or(0);
            if let Some(i) = segmented(ui, "shape", &["Rect", "Rounded", "Ellipse"], idx) {
                o.shape = shapes[i];
            }
        }
        StyleSlot::Step => {
            heading(ui, t, "Numbering");
            let seqs = [
                StepSequence::Numbers,
                StepSequence::UpperLetters,
                StepSequence::LowerLetters,
            ];
            let idx = seqs.iter().position(|k| *k == o.sequence).unwrap_or(0);
            if let Some(i) = segmented(ui, "sequence", &["1 2 3", "A B C", "a b c"], idx) {
                o.sequence = seqs[i];
            }
            let next = st.doc().next_step_value(o.sequence);
            ui.label(
                egui::RichText::new(format!("Next badge: {}", o.sequence.label(next)))
                    .color(t.text_muted),
            );
        }
        StyleSlot::Blur => {
            heading(ui, t, "Redact");
            if let Some(i) = segmented(
                ui,
                "blur-mode",
                &["Blur", "Pixelate"],
                usize::from(o.pixelate),
            ) {
                o.pixelate = i == 1;
            }
            ui.add_space(8.0);
            egui::Grid::new("blur-grid").num_columns(2).show(ui, |ui| {
                merge |= slider_row(ui, "Strength", &mut o.blur, BLUR_RANGE, " px");
            });
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(REDACTION_NOTE)
                    .small()
                    .color(t.text_muted),
            );
        }
        StyleSlot::Spotlight => {
            heading(ui, t, "Spotlight");
            egui::Grid::new("spot-grid").num_columns(2).show(ui, |ui| {
                let mut pct = o.dim * 100.0;
                let before_pct = pct;
                merge |= slider_row(ui, "Darkness", &mut pct, 10.0..=95.0, "%");
                if (pct - before_pct).abs() > 1e-6 {
                    o.dim = pct / 100.0;
                }
            });
        }
        StyleSlot::Magnify => {
            heading(ui, t, "Magnify");
            if let Some(i) = segmented(ui, "lens", &["Circle", "Square"], usize::from(!o.circle)) {
                o.circle = i == 0;
            }
            ui.add_space(8.0);
            egui::Grid::new("zoom-grid").num_columns(2).show(ui, |ui| {
                let mut z = o.zoom * 10.0;
                let range = (ZOOM_RANGE.start() * 10.0)..=(ZOOM_RANGE.end() * 10.0);
                let name = ui.label("Zoom");
                let r = ui
                    .add(
                        egui::Slider::new(&mut z, range)
                            .step_by(5.0)
                            .clamping(egui::SliderClamping::Edits)
                            .show_value(false)
                            .trailing_fill(true),
                    )
                    .labelled_by(name.id);
                merge |= r.dragged();
                if r.changed() {
                    o.zoom = z / 10.0;
                }
                ui.end_row();
            });
            ui.label(egui::RichText::new(format!("{:.1}×", o.zoom)).color(t.text_muted));
        }
        _ => {}
    }
    if o != before {
        st.set_options(o, merge);
    }
}
