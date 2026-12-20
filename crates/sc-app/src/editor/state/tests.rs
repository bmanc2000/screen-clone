use super::handles::curve_mid;
use super::*;
use sc_core::Size;

fn measure(s: &Style, text: &str, _w: f32) -> (f32, f32) {
    #[allow(clippy::cast_precision_loss)]
    let lines = text.lines().count().max(1) as f32;
    (100.0, s.font_size * 1.2 * lines)
}

fn editor() -> EditorState {
    EditorState::new(Document::new(Size::new(800, 600)), Arc::new(measure))
}

fn drag(e: &mut EditorState, a: Point, b: Point) {
    e.pointer_down(a, 1.0);
    let mid = Point::new(f32::midpoint(a.x, b.x), f32::midpoint(a.y, b.y));
    e.pointer_drag(mid, 1.0);
    e.pointer_drag(b, 1.0);
    e.pointer_up();
}

#[test]
fn drawing_an_arrow_is_one_undo_step() {
    let mut e = editor();
    e.set_tool(Tool::Arrow);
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
    e.undo();
    assert_eq!(e.doc().objects, [] as [sc_core::Object; 0]);
    e.redo();
    assert_eq!(e.doc().objects.len(), 1);
}

#[test]
fn a_click_without_drag_draws_nothing() {
    let mut e = editor();
    e.set_tool(Tool::Shape);
    e.pointer_down(Point::new(5.0, 5.0), 1.0);
    e.pointer_drag(Point::new(5.5, 5.0), 1.0);
    e.pointer_up();
    assert_eq!(e.doc().objects, [] as [sc_core::Object; 0]);
    assert!(!e.can_undo());
}

#[test]
fn select_move_and_delete() {
    let mut e = editor();
    e.set_tool(Tool::Shape);
    drag(&mut e, Point::new(10.0, 10.0), Point::new(60.0, 60.0));
    e.set_tool(Tool::Select);
    e.pointer_down(Point::new(500.0, 500.0), 1.0);
    e.pointer_up();
    assert!(e.selected().is_none());
    drag(&mut e, Point::new(30.0, 30.0), Point::new(40.0, 50.0));
    assert_eq!(
        e.doc().objects[0].bounds(),
        Rect::new(20.0, 30.0, 50.0, 50.0)
    );
    e.undo();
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
    e.set_tool(Tool::Shape);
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
    e.set_tool(Tool::Arrow);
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
    e.set_tool(Tool::Text);
    e.pointer_down(Point::new(20.0, 20.0), 1.0);
    e.pointer_up();
    assert!(e.doc().objects.is_empty(), "nothing until committed");
    e.text_edit_mut().unwrap().text = "Hello\nworld".into();
    e.set_tool(Tool::Select);
    assert_eq!(e.doc().objects.len(), 1);
    let rect = e.doc().objects[0].bounds();
    assert!(
        (rect.height - 24.0 * 1.2 * 2.0).abs() < 0.01,
        "fitted to two lines"
    );
    // Double-click to edit, clear it, commit: the object goes.
    e.double_click(Point::new(30.0, 30.0), 1.0);
    e.text_edit_mut().unwrap().text.clear();
    e.escape();
    assert_eq!(e.doc().objects, [] as [sc_core::Object; 0]);
    e.undo();
    assert_eq!(e.doc().objects.len(), 1);
}

#[test]
fn empty_new_text_adds_nothing() {
    let mut e = editor();
    e.set_tool(Tool::Text);
    e.pointer_down(Point::new(20.0, 20.0), 1.0);
    e.escape();
    assert_eq!(e.doc().objects, [] as [sc_core::Object; 0]);
    assert!(!e.can_undo());
}

#[test]
fn crop_is_drawn_then_applied_and_undoable() {
    let mut e = editor();
    e.set_tool(Tool::Crop);
    drag(&mut e, Point::new(-50.0, 10.0), Point::new(200.0, 110.0));
    assert_eq!(e.crop_draft(), Some(Rect::new(0.0, 10.0, 200.0, 100.0)));
    assert_eq!(e.doc().crop, None, "not applied yet");
    e.apply_crop();
    assert_eq!(e.doc().crop, Some(Rect::new(0.0, 10.0, 200.0, 100.0)));
    assert_eq!(e.shown_rect(), Rect::new(0.0, 0.0, 800.0, 600.0));
    e.set_tool(Tool::Select);
    assert_eq!(e.shown_rect(), Rect::new(0.0, 10.0, 200.0, 100.0));
    e.undo();
    assert_eq!(e.doc().crop, None);
}

#[test]
fn style_edits_restyle_the_selection_and_stick_for_the_tool() {
    let mut e = editor();
    e.set_tool(Tool::Arrow);
    drag(&mut e, Point::new(0.0, 0.0), Point::new(50.0, 50.0));
    let mut s = e.current_style().unwrap();
    for w in [5.0, 6.0, 7.0] {
        s.stroke_width = w;
        e.set_style(s.clone(), true);
    }
    e.seal();
    assert_eq!(e.doc().objects[0].style.stroke_width, 7.0);
    assert_eq!(e.styles.arrow.stroke_width, 7.0);
    e.undo();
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
    e.set_tool(Tool::Shape);
    drag(&mut e, Point::new(10.0, 10.0), Point::new(60.0, 60.0));
    let id = e.doc().objects[0].id;
    e.toggle_hidden(id);
    e.set_tool(Tool::Select);
    e.pointer_down(Point::new(30.0, 30.0), 1.0);
    e.pointer_up();
    assert!(e.selected().is_none());
}

#[test]
fn revision_changes_with_every_edit() {
    let mut e = editor();
    let r0 = e.revision();
    e.set_tool(Tool::Arrow);
    drag(&mut e, Point::new(0.0, 0.0), Point::new(50.0, 50.0));
    let r1 = e.revision();
    assert!(r1 > r0);
    e.undo();
    assert!(e.revision() > r1);
}

fn add_text(e: &mut EditorState, text: &str) -> ObjectId {
    e.set_tool(Tool::Text);
    e.pointer_down(Point::new(20.0, 20.0), 1.0);
    e.pointer_up();
    e.text_edit_mut().unwrap().text = text.into();
    e.set_tool(Tool::Select);
    e.doc().objects.last().unwrap().id
}

#[test]
fn larger_font_grows_the_text_box_in_one_step() {
    let mut e = editor();
    let id = add_text(&mut e, "one\ntwo");
    let before = e.doc().object(id).unwrap().bounds();
    e.select(Some(id));
    let mut s = e.current_style().unwrap();
    s.font_size = 48.0;
    e.set_style(s, false);
    let after = e.doc().object(id).unwrap().bounds();
    assert!((after.height - 48.0 * 1.2 * 2.0).abs() < 0.01);
    assert!(after.height > before.height);
    e.undo();
    assert_eq!(e.doc().object(id).unwrap().bounds(), before);
}

#[test]
fn resizing_a_text_box_refits_its_height() {
    let mut e = editor();
    let id = add_text(&mut e, "a\nb\nc");
    e.select(Some(id));
    let b = e.doc().object(id).unwrap().bounds();
    // Drag the bottom edge up: the height snaps back to what the text needs.
    drag(
        &mut e,
        Point::new(b.x + b.width / 2.0, b.bottom()),
        Point::new(b.x + b.width / 2.0, b.y + 5.0),
    );
    assert!((e.doc().object(id).unwrap().bounds().height - b.height).abs() < 0.01);
}

#[test]
fn undo_during_a_drag_ends_the_gesture() {
    let mut e = editor();
    e.set_tool(Tool::Arrow);
    e.pointer_down(Point::new(0.0, 0.0), 1.0);
    e.pointer_drag(Point::new(40.0, 40.0), 1.0);
    assert_eq!(e.doc().objects.len(), 1);
    e.undo();
    assert_eq!(e.doc().objects, []);
    // The rest of the drag does nothing and nothing panics.
    e.pointer_drag(Point::new(80.0, 80.0), 1.0);
    e.pointer_up();
    assert_eq!(e.doc().objects, []);
    e.redo();
    assert_eq!(e.doc().objects.len(), 1);
}

#[test]
fn crop_snaps_has_a_minimum_and_survives_a_stray_click() {
    let mut e = editor();
    e.set_tool(Tool::Crop);
    drag(&mut e, Point::new(10.4, 10.6), Point::new(100.7, 50.2));
    assert_eq!(e.crop_draft(), Some(Rect::new(10.0, 11.0, 91.0, 39.0)));
    e.apply_crop();
    // A click without a drag keeps the draft, and Enter does not drop the crop.
    e.pointer_down(Point::new(300.0, 300.0), 1.0);
    e.pointer_up();
    e.apply_crop();
    assert_eq!(e.doc().crop, Some(Rect::new(10.0, 11.0, 91.0, 39.0)));
    // Too small: the previous draft stays.
    drag(&mut e, Point::new(200.0, 200.0), Point::new(203.0, 260.0));
    assert_eq!(e.crop_draft(), Some(Rect::new(10.0, 11.0, 91.0, 39.0)));
}

#[test]
fn held_arrow_key_nudges_merge_into_one_step() {
    let mut e = editor();
    e.set_tool(Tool::Shape);
    drag(&mut e, Point::new(10.0, 10.0), Point::new(60.0, 60.0));
    for _ in 0..5 {
        e.nudge(1.0, 0.0);
    }
    e.seal();
    assert_eq!(e.doc().objects[0].bounds().x, 15.0);
    e.undo();
    assert_eq!(e.doc().objects[0].bounds().x, 10.0);
}

#[test]
fn edited_clears_after_a_save_and_returns_with_new_edits() {
    let mut e = editor();
    assert!(!e.is_edited());
    e.set_tool(Tool::Shape);
    drag(&mut e, Point::new(10.0, 10.0), Point::new(60.0, 60.0));
    assert!(e.is_edited());
    e.mark_saved(e.doc().clone());
    assert!(!e.is_edited());
    e.nudge(1.0, 0.0);
    assert!(e.is_edited());
    e.undo();
    assert!(
        !e.is_edited(),
        "undoing back to the saved state is not an edit"
    );
}

#[test]
fn a_save_under_a_new_id_gives_the_document_that_id() {
    let mut e = editor();
    e.set_tool(Tool::Shape);
    drag(&mut e, Point::new(10.0, 10.0), Point::new(60.0, 60.0));
    // Saved as a new capture: the file holds the document under a fresh id.
    let mut written = e.doc().clone();
    written.id = Some(sc_core::DocumentId::new());
    e.mark_saved(written.clone());
    assert_eq!(e.doc().id, written.id);
    assert!(!e.is_edited(), "taking on the id is not an edit");
    e.undo();
    assert_eq!(e.doc().id, written.id, "undo keeps the id");
}
