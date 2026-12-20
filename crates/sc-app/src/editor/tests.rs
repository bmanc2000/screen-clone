//! UI tests driving the real editor through `egui_kittest`: keys, pointer drags and buttons.

use eframe::egui::{self, Key, Modifiers, Pos2, Theme, ThemePreference, pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable as _;
use sc_core::ObjectKind;
use sc_render::FontBook;

use super::state::Tool;
use super::{Action, Editor};
use crate::theme;

struct TestApp {
    editor: Editor,
    actions: Vec<Action>,
}

fn harness() -> Harness<'static, TestApp> {
    let mut opened = false;
    let mut h = Harness::builder()
        .with_size(egui::vec2(1280.0, 800.0))
        .build_ui_state(
            move |ui, app: &mut TestApp| {
                if !opened {
                    theme::install(ui.ctx());
                    let img =
                        image::RgbaImage::from_pixel(400, 300, image::Rgba([200, 210, 220, 255]));
                    app.editor.open(ui.ctx(), img, "test".into()).unwrap();
                    opened = true;
                }
                let actions = app.editor.show(ui, |_| {});
                app.actions.extend(actions);
            },
            TestApp {
                editor: Editor::new(FontBook::bundled()),
                actions: Vec::new(),
            },
        );
    h.run();
    h
}

fn tool(h: &Harness<'_, TestApp>) -> Tool {
    h.state().editor.state().unwrap().tool()
}

fn objects(h: &Harness<'_, TestApp>) -> usize {
    h.state().editor.state().unwrap().doc().objects.len()
}

fn screen(h: &Harness<'_, TestApp>, x: f32, y: f32) -> Pos2 {
    h.state().editor.mapping().unwrap().to_screen(pos2(x, y))
}

fn drag(h: &mut Harness<'_, TestApp>, from: Pos2, to: Pos2) {
    h.hover_at(from);
    h.run();
    h.drag_at(from);
    h.run();
    let mid = from + (to - from) / 2.0;
    h.hover_at(mid);
    h.run();
    h.hover_at(to);
    h.run();
    h.drop_at(to);
    h.run();
}

#[test]
fn tool_shortcuts_switch_tools() {
    let mut h = harness();
    assert_eq!(tool(&h), Tool::Select);
    for (key, want) in [
        (Key::A, Tool::Arrow),
        (Key::R, Tool::Shape),
        (Key::T, Tool::Text),
        (Key::X, Tool::Crop),
        (Key::V, Tool::Select),
    ] {
        h.key_press(key);
        h.run();
        assert_eq!(tool(&h), want, "{key:?}");
    }
}

#[test]
fn every_tool_has_a_working_shortcut_and_rail_button() {
    let mut h = harness();
    for t in Tool::ALL {
        let key = Key::from_name(&t.shortcut().to_string()).unwrap();
        h.key_press(key);
        h.run();
        assert_eq!(tool(&h), t, "{key:?}");
        // The picker hands back to the tool before it; reset through Select.
        h.key_press(Key::V);
        h.run();
        h.get_by_label(&format!("{} ({})", t.label(), t.shortcut()))
            .click();
        h.run();
        assert_eq!(tool(&h), t, "rail button");
        h.key_press(Key::V);
        h.run();
    }
}

#[test]
fn the_effects_window_sets_a_border_and_the_export_grows() {
    let mut h = harness();
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::ALT, Key::I);
    h.run();
    // The row's label and its switch share the name; the switch comes second.
    h.query_all_by_label("Border").last().unwrap().click();
    h.run();
    let doc = h.state().editor.state().unwrap().doc().clone();
    let b = doc.effects.border.expect("border on");
    assert_eq!(
        (doc.output_size().width, doc.output_size().height),
        (400 + 2 * b.width, 300 + 2 * b.width)
    );
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert!(h.state().editor.state().unwrap().doc().effects.is_none());
}

#[test]
fn blur_drawn_on_the_canvas_can_be_locked_from_the_layers_list() {
    let mut h = harness();
    h.key_press(Key::B);
    h.run();
    let (a, b) = (screen(&h, 100.0, 100.0), screen(&h, 200.0, 150.0));
    drag(&mut h, a, b);
    let doc = h.state().editor.state().unwrap().doc().clone();
    assert!(matches!(doc.objects[0].kind, ObjectKind::Blur { .. }));
    h.get_by_label("Lock").click();
    h.run();
    assert!(h.state().editor.state().unwrap().doc().objects[0].locked);
    h.key_press(Key::Delete);
    h.run();
    assert_eq!(objects(&h), 1, "a locked object is not deleted");
}

#[test]
fn presets_apply_and_save_per_tool() {
    let mut h = harness();
    h.key_press(Key::A);
    h.run();
    h.get_by_label("Preset 2").click();
    h.run();
    let style = |h: &Harness<'_, TestApp>| h.state().editor.state().unwrap().current_style();
    assert_eq!(style(&h).unwrap().stroke, sc_core::Color::HIGHLIGHT_YELLOW);
    h.get_by_label("#22A06B").click();
    h.run();
    h.get_by_label("Save preset").click();
    h.run();
    let saved = h.state().editor.presets().of(sc_core::StyleSlot::Arrow);
    assert_eq!(saved.len(), 5);
    assert_eq!(saved.last(), style(&h).as_ref());
    // Other tools keep their own presets.
    assert_eq!(
        h.state().editor.presets().of(sc_core::StyleSlot::Pen).len(),
        3
    );
}

#[test]
fn tool_rail_buttons_switch_tools() {
    let mut h = harness();
    h.get_by_label("Shape (R)").click();
    h.run();
    assert_eq!(tool(&h), Tool::Shape);
}

#[test]
fn dragging_with_the_arrow_tool_draws_an_arrow_then_undo_redo() {
    let mut h = harness();
    h.key_press(Key::A);
    h.run();
    let (a, b) = (screen(&h, 50.0, 60.0), screen(&h, 250.0, 160.0));
    drag(&mut h, a, b);
    assert_eq!(objects(&h), 1);
    let doc = h.state().editor.state().unwrap().doc().clone();
    let ObjectKind::Arrow { start, end, .. } = doc.objects[0].kind else {
        panic!("expected an arrow, got {:?}", doc.objects[0].kind);
    };
    assert!(
        (start.x - 50.0).abs() < 1.5 && (start.y - 60.0).abs() < 1.5,
        "{start:?}"
    );
    assert!(
        (end.x - 250.0).abs() < 1.5 && (end.y - 160.0).abs() < 1.5,
        "{end:?}"
    );

    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run();
    assert_eq!(objects(&h), 0, "Ctrl+Z undoes the whole drag");
    h.key_press_modifiers(Modifiers::COMMAND, Key::Y);
    h.run();
    assert_eq!(objects(&h), 1, "Ctrl+Y redoes it");
    h.get_by_label("Undo (Ctrl+Z)").click();
    h.run();
    assert_eq!(objects(&h), 0, "the Undo button works too");
}

#[test]
fn delete_removes_the_selection() {
    let mut h = harness();
    h.key_press(Key::R);
    h.run();
    let (a, b) = (screen(&h, 100.0, 100.0), screen(&h, 200.0, 180.0));
    drag(&mut h, a, b);
    assert_eq!(objects(&h), 1);
    h.key_press(Key::Delete);
    h.run();
    assert_eq!(objects(&h), 0);
}

#[test]
fn theme_button_cycles_preferences() {
    let mut h = harness();
    assert_eq!(
        h.ctx.options(|o| o.theme_preference),
        ThemePreference::System
    );
    h.get_by_label("Theme").click();
    h.run();
    assert_eq!(h.ctx.theme(), Theme::Dark);
    h.get_by_label("Theme").click();
    h.run();
    assert_eq!(h.ctx.theme(), Theme::Light);
    assert_eq!(
        h.ctx.global_style().visuals.panel_fill,
        theme::LIGHT.surface
    );
}

#[test]
fn export_buttons_and_shortcuts_raise_actions() {
    let mut h = harness();
    h.get_by_label("Copy").click();
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::S);
    h.run();
    h.key_press_modifiers(Modifiers::COMMAND, Key::E);
    h.run();
    let a = &h.state().actions;
    assert!(
        a.contains(&Action::Copy)
            && a.contains(&Action::SaveAs)
            && a.contains(&Action::QuickExport),
        "{a:?}"
    );
    assert!(
        !a.contains(&Action::Save),
        "Ctrl+Shift+S is not Ctrl+S: {a:?}"
    );
    h.key_press_modifiers(Modifiers::COMMAND, Key::S);
    h.run();
    h.get_by_label("Save").click();
    h.run();
    let saves = h
        .state()
        .actions
        .iter()
        .filter(|a| **a == Action::Save)
        .count();
    assert_eq!(saves, 2);
}

#[test]
fn typing_in_a_text_box_does_not_trigger_shortcuts() {
    let mut h = harness();
    // A shape that Delete would remove if the shortcut fired.
    h.key_press(Key::R);
    h.run();
    let (a, b) = (screen(&h, 20.0, 20.0), screen(&h, 80.0, 80.0));
    drag(&mut h, a, b);
    assert_eq!(objects(&h), 1);
    h.key_press(Key::T);
    h.run();
    let at = screen(&h, 150.0, 150.0);
    h.drag_at(at);
    h.run();
    h.drop_at(at);
    h.run();
    h.run();
    assert!(h.state().editor.state().unwrap().text_edit().is_some());
    for (key, text) in [(Key::V, "v"), (Key::X, "x")] {
        h.event(egui::Event::Text(text.into()));
        h.key_press(key);
        h.run();
    }
    h.key_press(Key::Delete);
    h.run();
    let st = h.state().editor.state().unwrap();
    assert_eq!(
        st.tool(),
        Tool::Text,
        "V and X were typed, not tool switches"
    );
    assert_eq!(st.text_edit().unwrap().text, "vx");
    assert_eq!(objects(&h), 1, "Delete edited the text, not the shape");
}

#[test]
fn text_still_being_typed_counts_as_unsaved() {
    let mut h = harness();
    h.key_press(Key::T);
    h.run();
    let at = screen(&h, 150.0, 150.0);
    h.hover_at(at);
    h.run();
    h.drag_at(at);
    h.run();
    h.drop_at(at);
    h.run();
    h.run();
    h.event(egui::Event::Text("note".into()));
    h.run();
    assert_eq!(objects(&h), 0, "not committed yet");
    assert_eq!(
        h.state()
            .editor
            .state()
            .unwrap()
            .text_edit()
            .map(|t| t.text.as_str()),
        Some("note")
    );
    let unsaved = h
        .state_mut()
        .editor
        .take_unsaved()
        .expect("typing is an edit");
    assert!(
        matches!(&unsaved.doc.objects[0].kind, ObjectKind::Text { text, .. } if text == "note")
    );
}

#[test]
fn saved_results_only_apply_to_their_own_document() {
    use sc_core::Point;
    let ctx = egui::Context::default();
    let mut ed = Editor::new(FontBook::bundled());
    let img = || image::RgbaImage::from_pixel(50, 50, image::Rgba([1, 2, 3, 255]));
    let edit = |ed: &mut Editor| {
        let st = ed.state_mut().unwrap();
        st.set_tool(Tool::Shape);
        st.pointer_down(Point::new(5.0, 5.0), 1.0);
        st.pointer_drag(Point::new(30.0, 30.0), 1.0);
        st.pointer_up();
    };
    // Two captures in the same second share a name.
    ed.open(&ctx, img(), "2026-12-19_10-00-00".into()).unwrap();
    edit(&mut ed);
    let first = ed.take_unsaved().unwrap();
    ed.open(&ctx, img(), "2026-12-19_10-00-00".into()).unwrap();
    edit(&mut ed);
    assert_ne!(first.generation, ed.export().unwrap().generation);
    // The first document's export finishing late must not clear the second's edits.
    let current = ed.export().unwrap().doc;
    ed.mark_saved(first.generation, current, "first.scln".into(), "v1".into());
    assert!(ed.is_edited());
    assert_eq!(ed.path(), None, "nor give it the first document's file");
    let second = ed.export().unwrap();
    ed.mark_saved(
        second.generation,
        second.doc,
        "second.scln".into(),
        "v2".into(),
    );
    assert_eq!(ed.export().unwrap().version.as_deref(), Some("v2"));
    assert!(!ed.is_edited());
    assert_eq!(ed.path(), Some(std::path::Path::new("second.scln")));
    // Moving the file to the trash moves where later saves go.
    ed.retarget(
        std::path::Path::new("second.scln"),
        std::path::Path::new("Trash/second.scln"),
    );
    assert_eq!(
        ed.export().unwrap().path.as_deref(),
        Some(std::path::Path::new("Trash/second.scln"))
    );
}

#[test]
fn reopening_a_saved_document_restores_editable_annotations() {
    use sc_core::Point;
    let ctx = egui::Context::default();
    let mut ed = Editor::new(FontBook::bundled());
    let img = image::RgbaImage::from_pixel(60, 40, image::Rgba([1, 2, 3, 255]));
    ed.open(&ctx, img, "cap".into()).unwrap();
    let st = ed.state_mut().unwrap();
    st.set_tool(Tool::Arrow);
    st.pointer_down(Point::new(5.0, 5.0), 1.0);
    st.pointer_drag(Point::new(30.0, 20.0), 1.0);
    st.pointer_up();
    let export = ed.take_unsaved().unwrap();
    // Write it the way the output worker does, then open the file again.
    let dir = tempfile::tempdir().unwrap();
    let contents = sc_format::Contents {
        document: export.doc.clone(),
        base: export.image.clone(),
        base_png: export.base_png.clone(),
        assets: export.assets.clone(),
    };
    let path = sc_format::save_new(dir.path(), &export.name, &contents, &contents.base).unwrap();
    let back = sc_format::read(&path).unwrap();
    ed.open_contents(&ctx, back, Some(path.clone()), None, "cap".into());
    assert!(!ed.is_edited());
    assert_eq!(ed.path(), Some(path.as_path()));
    let st = ed.state_mut().unwrap();
    assert_eq!(st.doc().objects, export.doc.objects);
    // Still an editable object: select it and delete it, then undo.
    st.set_tool(Tool::Select);
    st.select(Some(export.doc.objects[0].id));
    st.delete_selected();
    assert_eq!(st.doc().objects, []);
    st.undo();
    assert_eq!(st.doc().objects.len(), 1);
}

/// Times the old approach (re-render every annotation over the whole canvas on each pointer
/// move) against the layered one (re-render a tile around the dragged object) on a 4K capture.
#[test]
#[ignore = "manual: prints layer timings; run with --release for representative numbers"]
fn layer_timing() {
    use sc_core::{Document, Object, Rect, ShapeKind, Size};
    use sc_render::PixelRect;
    use std::time::Instant;
    let (w, h) = (3840, 2160);
    let img = image::RgbaImage::from_pixel(w, h, image::Rgba([200, 210, 220, 255]));
    let mut doc = Document::new(Size::new(w, h));
    for i in 0..30u8 {
        let f = f32::from(i);
        doc.objects.push(Object::new(ObjectKind::Shape {
            rect: Rect::new(100.0 + f * 120.0, 100.0 + f * 60.0, 200.0, 120.0),
            shape: ShapeKind::Rectangle,
        }));
    }
    let fonts = FontBook::bundled();
    let pixels = sc_render::premultiplied(&img).unwrap();
    let full = PixelRect::covering(doc.visible_rect(), w, h).unwrap();
    let time = |label: &str, f: &dyn Fn()| {
        let start = Instant::now();
        for _ in 0..5 {
            f();
        }
        println!(
            "{label}: {:.1} ms",
            start.elapsed().as_secs_f64() * 1000.0 / 5.0
        );
    };
    let patches = sc_render::Patches::default();
    let upload = |pm: &sc_render::Pixmap| {
        let _ = egui::ColorImage::from_rgba_premultiplied(
            [pm.width() as usize, pm.height() as usize],
            pm.data(),
        );
    };
    time("before: full-res layer of every object per move", &|| {
        let pm = sc_render::render_region(&doc, &pixels, full, 1.0, &fonts, &patches, &|_| true)
            .unwrap();
        upload(&pm);
    });
    let active = &doc.objects[15];
    let around = PixelRect::covering(sc_render::paint_bounds(active), w, h).unwrap();
    time("after: tile around the dragged object per move", &|| {
        let pm = sc_render::render_region(&doc, &pixels, around, 1.0, &fonts, &patches, &|_| true)
            .unwrap();
        upload(&pm);
    });
    time(
        "after: static layer at fit zoom (0.25), once per drag",
        &|| {
            let pm =
                sc_render::render_region(&doc, &pixels, full, 0.25, &fonts, &patches, &|_| true)
                    .unwrap();
            upload(&pm);
        },
    );
    // A large blur (a quarter of the image) and a magnifier: computed once, then cached.
    let mut blurred = doc.clone();
    blurred
        .objects
        .push(sc_core::Object::new(sc_core::ObjectKind::Blur {
            rect: sc_core::Rect::new(100.0, 100.0, 1920.0, 1080.0),
            radius: 24.0,
            pixelate: false,
        }));
    blurred
        .objects
        .push(sc_core::Object::new(sc_core::ObjectKind::Magnify {
            source: sc_core::Rect::new(500.0, 500.0, 200.0, 120.0),
            rect: sc_core::Rect::new(2500.0, 400.0, 600.0, 360.0),
            circle: true,
        }));
    time(
        "blur 1920×1080 r24, not cached (static layer at 0.25)",
        &|| {
            let fresh = sc_render::Patches::default();
            let pm =
                sc_render::render_region(&blurred, &pixels, full, 0.25, &fonts, &fresh, &|_| true)
                    .unwrap();
            upload(&pm);
        },
    );
    time(
        "blur 1920×1080 r24, cached (static layer at 0.25)",
        &|| {
            let pm =
                sc_render::render_region(&blurred, &pixels, full, 0.25, &fonts, &patches, &|_| {
                    true
                })
                .unwrap();
            upload(&pm);
        },
    );
}

#[test]
#[ignore = "manual: writes editor screenshots to SC_SHOT_DIR (default: the temp folder)"]
fn screenshot() {
    let dir =
        std::env::var_os("SC_SHOT_DIR").map_or_else(std::env::temp_dir, std::path::PathBuf::from);
    for (name, pref) in [
        ("dark", ThemePreference::Dark),
        ("light", ThemePreference::Light),
    ] {
        let mut h = harness();
        h.ctx.set_theme(pref);
        h.key_press(Key::A);
        h.run();
        let (a, b) = (screen(&h, 40.0, 40.0), screen(&h, 300.0, 200.0));
        drag(&mut h, a, b);
        h.key_press(Key::R);
        h.run();
        let (a, b) = (screen(&h, 60.0, 180.0), screen(&h, 200.0, 260.0));
        drag(&mut h, a, b);
        for (key, from, to) in [
            (Key::B, (300.0, 30.0), (380.0, 80.0)),
            (Key::H, (220.0, 230.0), (380.0, 250.0)),
            (Key::S, (20.0, 20.0), (220.0, 150.0)),
        ] {
            h.key_press(key);
            h.run();
            let (a, b) = (screen(&h, from.0, from.1), screen(&h, to.0, to.1));
            drag(&mut h, a, b);
        }
        h.key_press(Key::N);
        h.run();
        let p = screen(&h, 330.0, 150.0);
        drag(&mut h, p, p);
        h.key_press_modifiers(Modifiers::COMMAND | Modifiers::ALT, Key::I);
        h.run();
        h.query_all_by_label("Shadow").last().unwrap().click();
        h.run();
        let img = h.render().unwrap();
        img.save(dir.join(format!("editor-{name}.png"))).unwrap();
    }
}
