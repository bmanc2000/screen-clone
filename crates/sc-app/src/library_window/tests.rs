use std::path::Path;

use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable as _;
use jiff::Timestamp;
use sc_library::{Library, Scope};

use super::filter::short_time;
use super::*;

fn now() -> Zoned {
    // A Saturday afternoon, in UTC so the tests do not depend on the machine's time zone.
    "2026-12-19T15:00:00[UTC]".parse().unwrap()
}

fn ts(s: &str) -> i64 {
    s.parse::<Timestamp>().unwrap().as_second()
}

#[test]
fn captures_are_grouped_by_day() {
    let n = now();
    assert_eq!(group_label(ts("2026-12-19T08:00:00Z"), &n), "Today");
    assert_eq!(group_label(ts("2026-12-18T23:59:00Z"), &n), "Yesterday");
    assert_eq!(
        group_label(ts("2026-12-14T00:00:00Z"), &n),
        "Earlier this week"
    );
    assert_eq!(
        group_label(ts("2026-12-13T23:00:00Z"), &n),
        "Earlier this month"
    );
    assert_eq!(group_label(ts("2025-06-01T09:00:00Z"), &n), "June 2025");
}

#[test]
fn times_read_naturally() {
    let n = now();
    assert_eq!(short_time(ts("2026-12-19T11:06:00Z"), &n), "11:06");
    assert_eq!(short_time(ts("2026-12-18T10:42:00Z"), &n), "Yesterday");
    assert_eq!(short_time(ts("2026-12-14T09:15:00Z"), &n), "Mon");
    assert_eq!(short_time(ts("2026-11-02T09:15:00Z"), &n), "2 Nov");
    assert_eq!(short_time(ts("2025-11-02T09:15:00Z"), &n), "2 Nov 2025");
    assert_eq!(long_time(ts("2026-12-19T11:06:00Z"), &n), "Today, 11:06");
    assert_eq!(human_size(900), "900 B");
    assert_eq!(human_size(186_368), "182 KB");
    assert_eq!(human_size(3_565_158), "3.4 MB");
}

#[test]
fn filters_map_to_date_ranges() {
    let n = now();
    assert_eq!(
        Filter::Today.query(&n).from,
        Some(ts("2026-12-19T00:00:00Z"))
    );
    let week = Filter::ThisWeek.query(&n);
    assert_eq!(
        (week.from, week.to),
        (
            Some(ts("2026-12-14T00:00:00Z")),
            Some(ts("2026-12-21T00:00:00Z"))
        )
    );
    let year = Filter::Year(2025).query(&n);
    assert_eq!(
        (year.from, year.to),
        (
            Some(ts("2025-01-01T00:00:00Z")),
            Some(ts("2026-01-01T00:00:00Z"))
        )
    );
    // Today and the six days before it, from midnight: the same all day long.
    assert_eq!(
        Filter::Last7Days.query(&n).from,
        Some(ts("2026-12-13T00:00:00Z"))
    );
    assert_eq!(Filter::Trash.query(&n).scope, Scope::Trash);
    assert_eq!(
        Filter::Tag("bug".into()).query(&n).tag.as_deref(),
        Some("bug")
    );
}

fn capture(dir: &Path, stem: &str, app: &str, title: &str, at: &str, favorite: bool) {
    let mut doc = sc_core::Document::new(sc_core::Size::new(8, 6));
    doc.metadata.app_name = app.into();
    doc.metadata.window_title = title.into();
    doc.metadata.captured_at = at.into();
    doc.metadata.favorite = favorite;
    doc.metadata.tags = vec!["bug".into()];
    let c = sc_format::Contents::new(doc, image::RgbaImage::new(8, 6)).unwrap();
    sc_format::save_new(dir, stem, &c, &c.base).unwrap();
}

struct TestApp {
    window: LibraryWindow,
    lib: Library,
    actions: Vec<LibraryAction>,
}

/// A library window over a temp library (never the real one).
fn harness(dir: &Path) -> Harness<'static, TestApp> {
    let root = dir.join("lib");
    let lib = Library::open(&root, &dir.join("library.db")).unwrap();
    capture(
        &root,
        "a",
        "Microsoft Edge",
        "Invoices",
        "2026-12-19T11:06:00Z",
        false,
    );
    capture(
        &root,
        "b",
        "Windows Terminal",
        "Build failure log",
        "2026-12-18T10:42:00Z",
        true,
    );
    capture(
        &root,
        "c",
        "Zoom",
        "Standup notes",
        "2025-06-01T09:00:00Z",
        false,
    );
    lib.sync().unwrap();
    let mut installed = false;
    let mut h = Harness::builder()
        .with_size(egui::vec2(1440.0, 900.0))
        .build_ui_state(
            move |ui, app: &mut TestApp| {
                if !installed {
                    theme::install(ui.ctx());
                    installed = true;
                }
                let a = app.window.show(ui, Some(&app.lib), None, &now());
                app.actions.extend(a);
            },
            TestApp {
                window: LibraryWindow::default(),
                lib,
                actions: Vec::new(),
            },
        );
    h.run();
    h
}

fn shown(h: &Harness<'_, TestApp>) -> Vec<String> {
    h.state()
        .window
        .entries()
        .iter()
        .map(|e| e.name.clone())
        .collect()
}

#[test]
fn lists_captures_and_filters_from_the_sidebar() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(dir.path());
    assert_eq!(shown(&h), ["a", "b", "c"]);
    h.get_by_label("Favourites").click();
    h.run();
    assert_eq!(shown(&h), ["b"]);
    h.get_by_label("Zoom").click();
    h.run();
    assert_eq!(shown(&h), ["c"]);
    h.get_by_label("2026").click();
    h.run();
    assert_eq!(shown(&h), ["a", "b"]);
    h.get_by_label("All captures").click();
    h.run();
    assert_eq!(shown(&h), ["a", "b", "c"]);
}

#[test]
fn search_box_filters_as_you_type() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(dir.path());
    h.get_by_label("Search").click();
    h.run();
    h.get_by_label("Search").type_text("TERMINAL");
    h.run();
    assert_eq!(shown(&h).len(), 3, "no query while typing");
    std::thread::sleep(SEARCH_DEBOUNCE);
    h.run();
    assert_eq!(shown(&h), ["b"]);
}

#[test]
fn selecting_a_capture_shows_details_and_actions() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(dir.path());
    assert!(h.query_by_label("Open in editor").is_none());
    h.get_by_label("Build failure log").click();
    h.run();
    let path = h.state().window.selected().unwrap().path.clone();
    assert!(path.ends_with("b.scln"));
    for label in [
        "Open in editor",
        "Copy image",
        "Export",
        "Show in Explorer",
        "Move to Trash",
    ] {
        h.get_by_label(label).click();
        h.run();
    }
    h.get_by_label("Remove from favourites").click();
    h.run();
    h.get_by_label("Remove tag bug").click();
    h.run();
    h.get_by_label("Add tag").click();
    h.run();
    h.get_by_label("New tag").type_text("Release ");
    h.key_press(egui::Key::Enter);
    h.run();
    let a = &h.state().actions;
    let p = || path.clone();
    assert_eq!(
        *a,
        [
            LibraryAction::Open(p()),
            LibraryAction::CopyImage(p()),
            LibraryAction::Export(p()),
            LibraryAction::ShowInExplorer(p()),
            LibraryAction::Op(LibraryOp::Trash(p())),
            LibraryAction::Op(LibraryOp::Favorite(p(), false)),
            LibraryAction::Op(LibraryOp::RemoveTag(p(), "bug".into())),
            LibraryAction::Op(LibraryOp::AddTag(p(), "Release".into())),
        ]
    );
}

#[test]
fn trash_view_offers_restore_and_refreshes_on_changes() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = harness(dir.path());
    let a = h.state().window.entries()[0].path.clone();
    h.state().lib.move_to_trash(&a).unwrap();
    h.run();
    assert_eq!(shown(&h), ["b", "c"], "the index revision changed");
    h.get_by_label("Trash").click();
    h.run();
    assert_eq!(shown(&h), ["a"]);
    h.get_by_label("Invoices").click();
    h.run();
    assert!(h.query_by_label("Move to Trash").is_none());
    assert!(h.query_by_label("Open in editor").is_none());
    h.get_by_label("Restore").click();
    h.run();
    let trashed = h.state().lib.trash_dir().join("a.scln");
    assert_eq!(
        h.state().actions,
        [LibraryAction::Op(LibraryOp::Restore(trashed))]
    );
}

#[test]
fn only_visible_captures_are_laid_out() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib");
    let lib = Library::open(&root, &dir.path().join("library.db")).unwrap();
    capture(
        &root,
        "c0",
        "Edge",
        "Same title",
        "2026-12-19T11:00:00Z",
        false,
    );
    for i in 1..300 {
        std::fs::copy(root.join("c0.scln"), root.join(format!("c{i}.scln"))).unwrap();
    }
    lib.sync().unwrap();
    let mut window = LibraryWindow::default();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1440.0, 900.0))
        .build_ui(|ui| {
            window.show(ui, Some(&lib), None, &now());
        });
    h.run();
    let shown = h.query_all_by_label("Same title").count();
    assert!(shown > 0 && shown < 60, "{shown} of 300 cards laid out");
    drop(h);
    window.list_view = true;
    let mut h = Harness::builder()
        .with_size(egui::vec2(1440.0, 900.0))
        .build_ui(|ui| {
            window.show(ui, Some(&lib), None, &now());
        });
    h.run();
    let shown = h.query_all_by_label("Same title").count();
    assert!(shown > 0 && shown < 40, "{shown} of 300 rows laid out");
}

#[test]
#[ignore = "manual: writes library screenshots to SC_SHOT_DIR (default: the temp folder)"]
fn screenshot() {
    let out =
        std::env::var_os("SC_SHOT_DIR").map_or_else(std::env::temp_dir, std::path::PathBuf::from);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib");
    let lib = Library::open(&root, &dir.path().join("library.db")).unwrap();
    let items = [
        (
            "Microsoft Edge",
            "Invoices – Acme Billing",
            "2026-12-19T11:06:00Z",
            [98, 70, 234],
        ),
        (
            "Windows Terminal",
            "Build failure log",
            "2026-12-19T10:42:00Z",
            [30, 30, 30],
        ),
        (
            "PowerPoint",
            "Q4 roadmap slide",
            "2026-12-19T09:15:00Z",
            [196, 72, 22],
        ),
        (
            "Adobe Acrobat",
            "Contract page 3",
            "2026-12-18T08:51:00Z",
            [190, 30, 40],
        ),
        (
            "Microsoft Edge",
            "Grafana latency panel",
            "2026-12-16T08:51:00Z",
            [20, 30, 50],
        ),
        (
            "Zoom",
            "Standup notes",
            "2026-12-14T08:51:00Z",
            [40, 90, 220],
        ),
    ];
    for (i, (app, title, at, rgb)) in items.into_iter().enumerate() {
        let img = image::RgbaImage::from_fn(640, 400, |x, y| {
            if y < 40 {
                image::Rgba([rgb[0], rgb[1], rgb[2], 255])
            } else if (40..360).contains(&x) && y > 80 {
                image::Rgba([225, 228, 235, 255])
            } else {
                image::Rgba([245, 246, 248, 255])
            }
        });
        let mut doc = sc_core::Document::new(sc_core::Size::new(640, 400));
        doc.metadata.app_name = app.into();
        doc.metadata.window_title = title.into();
        doc.metadata.captured_at = at.into();
        doc.metadata.tags = match i {
            0 => vec!["billing".into()],
            1 => vec!["bug".into()],
            2 => vec!["docs".into()],
            _ => vec![],
        };
        let c = sc_format::Contents::new(doc, img).unwrap();
        sc_format::save_new(&root, &format!("cap{i}"), &c, &c.base).unwrap();
    }
    lib.sync().unwrap();
    for (name, pref) in [
        ("dark", egui::ThemePreference::Dark),
        ("light", egui::ThemePreference::Light),
    ] {
        let mut thumbs: Option<Thumbnails> = None;
        let mut window = LibraryWindow::default();
        let mut h = Harness::builder()
            .with_size(egui::vec2(1440.0, 900.0))
            .build_ui(|ui| {
                theme::install(ui.ctx());
                ui.ctx().set_theme(pref);
                let th = thumbs.get_or_insert_with(|| Thumbnails::new(ui.ctx()));
                window.show(ui, Some(&lib), Some(th), &now());
            });
        for _ in 0..20 {
            h.run();
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        h.get_by_label("Invoices – Acme Billing").click();
        h.run();
        h.run();
        let img = h.render().unwrap();
        img.save(out.join(format!("library-{name}.png"))).unwrap();
    }
}

/// Frame times of the library window over 5000 captures.
#[test]
#[ignore = "manual: prints timings; run with --nocapture"]
fn five_thousand_captures_frame_time() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib");
    let lib = Library::open(&root, &dir.path().join("library.db")).unwrap();
    capture(
        &root,
        "c0",
        "Edge",
        "Same title",
        "2026-12-19T11:00:00Z",
        false,
    );
    for i in 1..5000 {
        std::fs::copy(root.join("c0.scln"), root.join(format!("c{i}.scln"))).unwrap();
    }
    lib.sync().unwrap();
    let lib = std::sync::Arc::new(lib);
    let shared = std::sync::Arc::clone(&lib);
    let mut window = LibraryWindow::default();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1440.0, 900.0))
        .build_ui(move |ui| {
            window.show(ui, Some(&shared), None, &now());
        });
    h.step();
    // A change in the index makes the next frame query all 5000 again.
    lib.refresh_path(&root.join("c0.scln")).unwrap();
    let t = std::time::Instant::now();
    h.step();
    println!("frame that re-queries 5000: {:?}", t.elapsed());
    let t = std::time::Instant::now();
    for _ in 0..10 {
        h.step();
    }
    println!("later frames (no query): {:?} each", t.elapsed() / 10);
}
