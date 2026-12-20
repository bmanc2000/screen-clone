//! The layers list: every object, front first, with show/hide, lock and stacking buttons.

use eframe::egui::{self, CornerRadius, Rect, Sense, Ui, Vec2, pos2, vec2};
use sc_core::{Object, ObjectKind, ShapeKind};

use crate::editor::state::EditorState;
use crate::editor::widgets::{Icon, paint_icon};
use crate::theme::Tokens;

/// Draws the list and applies clicks: a row selects its object; the eye hides or shows it,
/// the padlock locks or unlocks it, the chevrons move it forward or back.
pub fn list(ui: &mut Ui, t: &Tokens, st: &mut EditorState) {
    let objects: Vec<Object> = st.doc().objects.iter().rev().cloned().collect();
    if objects.is_empty() {
        ui.label(egui::RichText::new("No annotations yet").color(t.text_muted));
    }
    let selected_id = st.selected().map(|o| o.id);
    let last = objects.len().saturating_sub(1);
    for (i, o) in objects.into_iter().enumerate() {
        let (row, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
        let mut label = layer_label(&o);
        let hidden_blur = o.hidden && matches!(o.kind, ObjectKind::Blur { .. });
        if hidden_blur {
            // A hidden blur is not applied anywhere, so copies and exports show the original.
            label.push_str(" (not applied)");
        }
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
        // Buttons from the right: eye, lock, down, up (front is at the top of the list).
        let mut clicked = false;
        let mut button = |n: f32, icon: Icon, tip: &str, enabled: bool| {
            let r = Rect::from_center_size(
                pos2(row.right() - 14.0 - n * 24.0, row.center().y),
                Vec2::splat(22.0),
            );
            let resp = ui
                .interact(
                    r,
                    ui.scope_id().with((tip, o.id.0)),
                    if enabled {
                        Sense::click()
                    } else {
                        Sense::hover()
                    },
                )
                .on_hover_text(tip);
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, tip));
            let c = if enabled {
                t.text_muted
            } else {
                t.text_muted.gamma_multiply(0.35)
            };
            paint_icon(ui.painter(), r.shrink(5.0), icon, c);
            let hit = enabled && resp.clicked();
            clicked |= hit;
            hit
        };
        let (eye, eye_tip) = if o.hidden {
            (
                Icon::EyeOff,
                if hidden_blur {
                    "Show (hidden: copies and exports show the original)"
                } else {
                    "Show"
                },
            )
        } else {
            (Icon::Eye, "Hide")
        };
        let (lock, lock_tip) = if o.locked {
            (Icon::Lock, "Unlock")
        } else {
            (Icon::Unlock, "Lock")
        };
        if button(0.0, eye, eye_tip, true) {
            st.toggle_hidden(o.id);
        } else if button(1.0, lock, lock_tip, true) {
            st.toggle_locked(o.id);
        } else if button(2.0, Icon::Down, "Send backward", i < last) {
            st.restack(o.id, false);
        } else if button(3.0, Icon::Up, "Bring forward", i > 0) {
            st.restack(o.id, true);
        } else if resp.clicked() && !clicked {
            st.select(Some(o.id));
        }
    }
}

pub fn kind_name(kind: &ObjectKind) -> &'static str {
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
        ObjectKind::Blur { pixelate: true, .. } => "Pixelate",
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
        ObjectKind::Text { .. } => Icon::Text,
        ObjectKind::Callout { .. } => Icon::Callout,
        ObjectKind::Step { .. } => Icon::Step,
        ObjectKind::Highlight { .. } => Icon::Highlight,
        ObjectKind::Blur { .. } => Icon::Blur,
        ObjectKind::Spotlight { .. } => Icon::Spotlight,
        ObjectKind::Magnify { .. } => Icon::Magnify,
        ObjectKind::Pen { .. } => Icon::Pen,
        ObjectKind::Shape { .. } | ObjectKind::Image { .. } => Icon::Shape,
    }
}

fn layer_label(o: &Object) -> String {
    let snippet = |s: &str| {
        let first = s.lines().next().unwrap_or("");
        let mut out: String = first.chars().take(20).collect();
        if first.chars().count() > 20 {
            out.push('…');
        }
        out
    };
    match &o.kind {
        ObjectKind::Text { text, .. } | ObjectKind::Callout { text, .. } => {
            format!("{}: {}", kind_name(&o.kind), snippet(text))
        }
        ObjectKind::Step {
            value, sequence, ..
        } => format!("Step {}", sequence.label(*value)),
        k => kind_name(k).to_owned(),
    }
}
