//! The row of saved presets at the top of the properties panel, with "Save preset".

use eframe::egui::{self, CornerRadius, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, vec2};
use sc_core::{Style, StyleSlot};

use crate::editor::state::EditorState;
use crate::editor::widgets::paint_icon;
use crate::editor::{c32, tool_icon};
use crate::presets::{MAX_PER_SLOT, Presets};
use crate::theme::Tokens;

/// The rail icon of the tool that draws `slot`'s objects.
fn slot_icon(slot: StyleSlot) -> crate::editor::widgets::Icon {
    use crate::editor::state::Tool;
    let tool = Tool::ALL
        .into_iter()
        .find(|t| t.slot() == Some(slot))
        .unwrap_or(Tool::Arrow);
    tool_icon(tool)
}

/// Draws the presets of `slot`. A click applies one to the selection (or the tool), a right
/// click offers to delete it, and "Save preset" adds the current style. Returns true when the
/// saved presets changed.
pub fn row(
    ui: &mut Ui,
    t: &Tokens,
    st: &mut EditorState,
    slot: StyleSlot,
    presets: &mut Presets,
) -> bool {
    let Some(current) = st.current_style() else {
        return false;
    };
    let list: Vec<Style> = presets.of(slot).to_vec();
    if list.is_empty() && matches!(slot, StyleSlot::Blur | StyleSlot::Spotlight) {
        return false;
    }
    let mut changed = false;
    ui.add_space(8.0);
    ui.label(egui::RichText::new("Presets").color(t.text_muted));
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        for (i, s) in list.iter().enumerate() {
            let label = format!("Preset {}", i + 1);
            let (r, resp) = ui.allocate_exact_size(vec2(44.0, 36.0), Sense::click());
            resp.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::Button, true, *s == current, &label)
            });
            let resp = resp.on_hover_text(&label);
            paint_chip(ui, t, r, slot, s, *s == current);
            if resp.clicked() {
                st.set_style(s.clone(), false);
            }
            resp.context_menu(|ui| {
                if ui.button("Delete preset").clicked() {
                    presets.remove(slot, i);
                    changed = true;
                    ui.close();
                }
            });
        }
        let can_add = list.len() < MAX_PER_SLOT && !list.contains(&current);
        if ui
            .add_enabled(can_add, egui::Button::new("Save preset"))
            .on_hover_text("Add the current style to this tool's presets")
            .clicked()
        {
            changed |= presets.add(slot, current.clone());
        }
    });
    changed
}

fn paint_chip(ui: &Ui, t: &Tokens, r: Rect, slot: StyleSlot, s: &Style, on: bool) {
    let p = ui.painter();
    p.rect_filled(r, CornerRadius::same(8), t.surface_2);
    if s.fill.a > 0 {
        p.rect_filled(r.shrink(6.0), CornerRadius::same(4), c32(s.fill));
    }
    let icon = Rect::from_center_size(r.center(), Vec2::splat(18.0));
    paint_icon(
        p,
        icon,
        slot_icon(slot),
        c32(sc_core::Color { a: 255, ..s.stroke }),
    );
    if on {
        p.rect_stroke(
            r,
            CornerRadius::same(8),
            Stroke::new(2.0, t.accent),
            StrokeKind::Inside,
        );
    }
}
