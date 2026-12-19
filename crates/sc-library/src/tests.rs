use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant, SystemTime};

use image::RgbaImage;
use sc_core::{Document, Object, ObjectKind, Rect, Size};
use sc_format::Contents;

use super::*;

struct Fixture {
    dir: tempfile::TempDir,
    lib: Library,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let lib =
            Library::open(&dir.path().join("lib"), &dir.path().join("db/library.db")).unwrap();
        Self { dir, lib }
    }

    fn root(&self) -> PathBuf {
        self.lib.root().to_path_buf()
    }

    fn db(&self) -> PathBuf {
        self.dir.path().join("db/library.db")
    }
}

fn contents(app: &str, title: &str, at: &str, tags: &[&str]) -> Contents {
    let mut doc = Document::new(Size::new(8, 6));
    doc.metadata.app_name = app.into();
    doc.metadata.window_title = title.into();
    doc.metadata.captured_at = at.into();
    doc.metadata.tags = tags.iter().map(|t| (*t).to_owned()).collect();
    Contents::new(doc, RgbaImage::new(8, 6)).unwrap()
}

fn capture(dir: &Path, stem: &str, app: &str, title: &str, at: &str, tags: &[&str]) -> PathBuf {
    let c = contents(app, title, at, tags);
    sc_format::save_new(dir, stem, &c, &c.base).unwrap()
}

fn sample(f: &Fixture) -> [PathBuf; 3] {
    let root = f.root();
    [
        capture(
            &root,
            "a",
            "Microsoft Edge",
            "Invoices – Acme Billing",
            "2026-12-19T11:06:00Z",
            &["billing"],
        ),
        capture(
            &root,
            "b",
            "Windows Terminal",
            "Build failure log",
            "2026-12-18T10:42:00Z",
            &["bug"],
        ),
        capture(
            &root,
            "c",
            "Zoom",
            "Standup notes",
            "2025-06-01T09:00:00Z",
            &[],
        ),
    ]
}

fn names(entries: &[Entry]) -> Vec<&str> {
    entries.iter().map(|e| e.name.as_str()).collect()
}

#[allow(clippy::needless_pass_by_value)] // reads better at the call sites
fn search(lib: &Library, q: Query) -> Vec<String> {
    lib.search(&q)
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect()
}

fn text(t: &str) -> Query {
    Query {
        text: t.into(),
        ..Query::default()
    }
}

#[test]
fn fresh_index_has_the_current_schema() {
    let f = Fixture::new();
    let conn = Connection::open(f.db()).unwrap();
    let v: u32 = conn
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(v, SCHEMA_VERSION);
}

#[test]
fn an_index_from_a_newer_build_is_rebuilt() {
    let f = Fixture::new();
    sample(&f);
    f.lib.sync().unwrap();
    let root = f.root();
    let db = f.db();
    drop(f.lib);
    {
        let conn = Connection::open(&db).unwrap();
        conn.pragma_update(None, "user_version", 99).unwrap();
    }
    let lib = Library::open(&root, &db).unwrap();
    assert_eq!(lib.counts().unwrap().all, 0, "the old tables are gone");
    assert_eq!(lib.sync().unwrap().indexed, 3);
    drop(f.dir);
}

#[test]
fn sync_indexes_captures_and_reads_their_metadata() {
    let f = Fixture::new();
    let [a, ..] = sample(&f);
    let r = f.lib.sync().unwrap();
    assert_eq!((r.indexed, r.removed, r.failed), (3, 0, 0));
    let all = f.lib.search(&Query::default()).unwrap();
    assert_eq!(names(&all), ["a", "b", "c"], "newest first");
    let e = f.lib.entry(&a).unwrap().unwrap();
    assert_eq!(e.path, a);
    assert_eq!(e.app, "Microsoft Edge");
    assert_eq!(e.title(), "Invoices – Acme Billing");
    assert_eq!(e.tags, ["billing"]);
    assert_eq!((e.width, e.height, e.annotations), (8, 6, 0));
    assert_eq!(
        e.captured_at,
        "2026-12-19T11:06:00Z"
            .parse::<jiff::Timestamp>()
            .unwrap()
            .as_second()
    );
    assert!(e.file_size > 0 && !e.in_trash && !e.favorite);
    // A second sync opens nothing.
    let r = f.lib.sync().unwrap();
    assert_eq!((r.indexed, r.unchanged), (0, 3));
}

#[test]
fn other_files_and_broken_captures_do_not_break_indexing() {
    let f = Fixture::new();
    sample(&f);
    let root = f.root();
    std::fs::write(root.join("old.png"), b"png").unwrap();
    std::fs::write(root.join("notes.txt"), b"hi").unwrap();
    std::fs::write(root.join("broken.scln"), b"not a zip").unwrap();
    std::fs::write(root.join("empty.scln"), b"").unwrap();
    std::fs::write(root.join(".x.1-0.scln.part"), b"partial").unwrap();
    std::fs::create_dir(root.join("folder.scln")).unwrap();
    std::fs::create_dir(root.join("Sub")).unwrap();
    capture(&root.join("Sub"), "nested", "", "", "", &[]);
    let r = f.lib.sync().unwrap();
    assert_eq!((r.indexed, r.failed), (3, 2));
    assert_eq!(f.lib.counts().unwrap().all, 3);
}

#[test]
fn search_matches_every_field_case_insensitively() {
    let f = Fixture::new();
    let [a, ..] = sample(&f);
    f.lib.sync().unwrap();
    let root = f.root();
    let mut c = contents(
        "Café App",
        "Ünïcode Window",
        "2026-01-01T00:00:00Z",
        &["Röntgen"],
    );
    c.document.metadata.url = Some("https://Acme.example/Billing".into());
    sc_format::save_new(&root, "d", &c, &c.base).unwrap();
    f.lib.sync().unwrap();

    assert_eq!(search(&f.lib, text("acme")), ["a", "d"], "title and URL");
    assert_eq!(search(&f.lib, text("TERMINAL")), ["b"], "app");
    assert_eq!(search(&f.lib, text("BUG")), ["b"], "tag");
    assert_eq!(search(&f.lib, text("café")), ["d"]);
    assert_eq!(search(&f.lib, text("ÜNÏCODE")), ["d"], "non-ASCII case");
    assert_eq!(search(&f.lib, text("röntgen")), ["d"]);
    assert_eq!(
        search(&f.lib, text("billing acme")),
        ["a", "d"],
        "all words"
    );
    assert_eq!(search(&f.lib, text("billing zoom")), Vec::<String>::new());
    assert_eq!(
        search(&f.lib, text("100%_")),
        Vec::<String>::new(),
        "no wildcards"
    );
    f.lib.add_tag(&a, "Q4 Review").unwrap();
    assert_eq!(search(&f.lib, text("q4")), ["a"], "new tags are searchable");
}

#[test]
fn filters_and_sorting() {
    let f = Fixture::new();
    let [a, b, _] = sample(&f);
    f.lib.sync().unwrap();
    let ts = |s: &str| s.parse::<jiff::Timestamp>().unwrap().as_second();
    let q = Query {
        from: Some(ts("2026-01-01T00:00:00Z")),
        to: Some(ts("2026-12-19T00:00:00Z")),
        ..Query::default()
    };
    assert_eq!(search(&f.lib, q), ["b"]);
    let q = Query {
        app: Some("Zoom".into()),
        ..Query::default()
    };
    assert_eq!(search(&f.lib, q), ["c"]);
    let q = Query {
        tag: Some("BILLING".into()),
        ..Query::default()
    };
    assert_eq!(search(&f.lib, q), ["a"]);
    f.lib.set_favorite(&b, true).unwrap();
    let q = Query {
        scope: Scope::Favorites,
        ..Query::default()
    };
    assert_eq!(search(&f.lib, q), ["b"]);
    let q = Query {
        sort: Sort::Oldest,
        ..Query::default()
    };
    assert_eq!(search(&f.lib, q), ["c", "b", "a"]);
    let q = Query {
        sort: Sort::Name,
        ..Query::default()
    };
    assert_eq!(search(&f.lib, q), ["b", "a", "c"], "by shown title");
    let q = Query {
        limit: Some(1),
        ..Query::default()
    };
    assert_eq!(search(&f.lib, q), ["a"]);
    let _ = a;
}

#[test]
fn tags_and_favourites_live_in_the_file_and_survive_a_rebuild() {
    let f = Fixture::new();
    let [a, ..] = sample(&f);
    f.lib.sync().unwrap();
    f.lib.add_tag(&a, "  docs   draft ").unwrap();
    f.lib.add_tag(&a, "BILLING").unwrap();
    f.lib.add_tag(&a, "   ").unwrap();
    let long = "x".repeat(200);
    f.lib.add_tag(&a, &long).unwrap();
    f.lib.set_favorite(&a, true).unwrap();
    let e = f.lib.entry(&a).unwrap().unwrap();
    assert_eq!(
        e.tags,
        ["billing", "docs draft", &"x".repeat(MAX_TAG_CHARS)]
    );
    assert!(e.favorite);
    f.lib.remove_tag(&a, "Billing").unwrap();
    let meta = sc_format::read_summary(&a).unwrap().document.metadata;
    assert_eq!(meta.tags, ["docs draft", &"x".repeat(MAX_TAG_CHARS)]);
    assert!(meta.favorite);

    // Throw the index away: everything comes back from the files.
    let root = f.root();
    drop(f.lib);
    std::fs::remove_file(f.dir.path().join("db/library.db")).unwrap();
    let lib = Library::open(&root, &f.dir.path().join("db/library.db")).unwrap();
    lib.sync().unwrap();
    let e = lib.entry(&a).unwrap().unwrap();
    assert!(e.favorite);
    assert_eq!(e.tags.len(), 2);
    let counts = lib.counts().unwrap();
    assert_eq!(counts.favorites, 1);
    assert_eq!(
        counts.tags,
        [
            ("bug".to_owned(), 1),
            ("docs draft".to_owned(), 1),
            ("x".repeat(64), 1)
        ]
    );
    // And `rebuild` gives the same result as a fresh sync.
    assert_eq!(lib.rebuild().unwrap().indexed, 3);
    assert_eq!(lib.counts().unwrap(), counts);
}

#[test]
fn counts_cover_apps_tags_and_trash() {
    let f = Fixture::new();
    let [a, ..] = sample(&f);
    capture(
        &f.root(),
        "e",
        "Zoom",
        "Retro",
        "2026-12-17T09:00:00Z",
        &["bug"],
    );
    f.lib.sync().unwrap();
    f.lib.move_to_trash(&a).unwrap();
    let c = f.lib.counts().unwrap();
    assert_eq!((c.all, c.favorites, c.trash), (3, 0, 1));
    assert_eq!(
        c.apps,
        [("Zoom".to_owned(), 2), ("Windows Terminal".to_owned(), 1)]
    );
    assert_eq!(c.tags, [("bug".to_owned(), 2)]);
    assert_eq!(c.times.len(), 3);
}

#[test]
fn trash_moves_restores_and_purges() {
    let f = Fixture::new();
    let [a, b, _] = sample(&f);
    f.lib.sync().unwrap();
    let rev = f.lib.revision();
    let trashed = f.lib.move_to_trash(&a).unwrap();
    assert!(f.lib.revision() > rev);
    assert_eq!(trashed, f.lib.trash_dir().join("a.scln"));
    assert!(!a.exists() && trashed.exists());
    assert_eq!(search(&f.lib, Query::default()), ["b", "c"]);
    let q = Query {
        scope: Scope::Trash,
        ..Query::default()
    };
    assert_eq!(search(&f.lib, q.clone()), ["a"]);
    // Search works inside the trash too.
    let in_trash = Query {
        text: "acme".into(),
        ..q.clone()
    };
    assert_eq!(search(&f.lib, in_trash), ["a"]);

    // A new capture takes the old name; restoring does not overwrite it.
    let newer = capture(&f.root(), "a", "", "", "", &[]);
    assert_eq!(newer, a);
    let restored = f.lib.restore(&trashed).unwrap();
    assert_eq!(restored, f.root().join("a_2.scln"));
    f.lib.sync().unwrap();
    assert_eq!(f.lib.counts().unwrap().all, 4);

    // Purge: only captures trashed more than 30 days ago go.
    let t1 = f.lib.move_to_trash(&b).unwrap();
    let t2 = f.lib.move_to_trash(&restored).unwrap();
    let now = SystemTime::now();
    let old = now - Duration::from_secs((TRASH_DAYS + 1) * 24 * 3600);
    std::fs::OpenOptions::new()
        .write(true)
        .open(&t1)
        .unwrap()
        .set_modified(old)
        .unwrap();
    std::fs::write(f.lib.trash_dir().join("keep.txt"), b"not ours").unwrap();
    assert_eq!(f.lib.purge_trash(now).unwrap(), 1);
    assert!(!t1.exists() && t2.exists());
    assert!(f.lib.trash_dir().join("keep.txt").exists());
    assert_eq!(search(&f.lib, q), ["a_2"]);
    assert!(matches!(
        f.lib.move_to_trash(&f.dir.path().join("elsewhere.scln")),
        Err(LibraryError::NotInLibrary(_))
    ));
}

#[test]
fn sync_follows_changes_made_while_the_app_was_closed() {
    let f = Fixture::new();
    let [first, second, third] = sample(&f);
    f.lib.sync().unwrap();
    std::fs::remove_file(&second).unwrap();
    std::fs::rename(&third, f.root().join("renamed.scln")).unwrap();
    let mut edited = sc_format::read(&first).unwrap();
    edited
        .document
        .objects
        .push(Object::new(ObjectKind::Highlight {
            rect: Rect::new(0.0, 0.0, 2.0, 2.0),
        }));
    sc_format::save(&first, &edited, &edited.base).unwrap();
    let r = f.lib.sync().unwrap();
    assert_eq!((r.indexed, r.removed), (2, 2));
    assert_eq!(search(&f.lib, Query::default()), ["a", "renamed"]);
    assert_eq!(f.lib.entry(&first).unwrap().unwrap().annotations, 1);
}

/// Waits until `ok()` holds, re-checking whenever the watcher reports a change.
fn wait_for(rx: &Receiver<()>, what: &str, ok: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ok() {
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "timed out waiting for {what}");
        let _ = rx.recv_timeout(left.min(Duration::from_millis(500)));
    }
}

#[test]
fn watcher_follows_changes_made_outside_the_app() {
    let f = Fixture::new();
    let lib = Arc::new(f.lib);
    let (tx, rx) = channel();
    let _w = watch::watch(Arc::clone(&lib), Duration::from_millis(50), move || {
        let _ = tx.send(());
    })
    .unwrap();
    let root = lib.root().to_path_buf();
    let all = || search(&lib, Query::default());

    let a = capture(&root, "a", "Edge", "First", "2026-12-19T11:00:00Z", &[]);
    wait_for(&rx, "an added file", || all() == ["a"]);

    std::fs::write(root.join("ignored.txt"), b"x").unwrap();
    let mut c = sc_format::read(&a).unwrap();
    c.document.metadata.window_title = "Changed".into();
    sc_format::save(&a, &c, &c.base).unwrap();
    wait_for(&rx, "a modified file", || {
        lib.entry(&a)
            .unwrap()
            .is_some_and(|e| e.window_title == "Changed")
    });

    let moved = root.join("moved.scln");
    std::fs::rename(&a, &moved).unwrap();
    wait_for(&rx, "a renamed file", || all() == ["moved"]);

    std::fs::create_dir_all(root.join(TRASH_DIR)).unwrap();
    std::fs::rename(&moved, root.join(TRASH_DIR).join("moved.scln")).unwrap();
    wait_for(&rx, "a file moved to the trash", || {
        all().is_empty() && lib.counts().unwrap().trash == 1
    });

    std::fs::remove_dir_all(root.join(TRASH_DIR)).unwrap();
    wait_for(&rx, "a deleted trash folder", || {
        lib.counts().unwrap().trash == 0
    });
    drop(f.dir);
}
