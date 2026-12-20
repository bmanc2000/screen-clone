use std::sync::Arc;
use std::sync::atomic::Ordering;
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

fn set_mtime(path: &Path, t: SystemTime) {
    std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(t)
        .unwrap();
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

    // Purge: only captures trashed more than 30 days ago go, by both the index's record and
    // the file's time.
    let t1 = f.lib.move_to_trash(&b).unwrap();
    let t2 = f.lib.move_to_trash(&restored).unwrap();
    let now = SystemTime::now();
    let day = Duration::from_hours(24);
    set_mtime(&t1, now - day * 31);
    std::fs::write(f.lib.trash_dir().join("keep.txt"), b"not ours").unwrap();
    assert_eq!(
        f.lib.purge_trash(now).unwrap(),
        0,
        "an old file time alone is not enough"
    );
    // A month later: t1 goes; t2's file time is in the future (a skewed clock), so it stays.
    set_mtime(&t2, now + day * 40);
    assert_eq!(f.lib.purge_trash(now + day * 31).unwrap(), 1);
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

#[test]
fn a_capture_dropped_into_the_trash_by_another_program_is_not_purged_at_once() {
    let f = Fixture::new();
    let [a, ..] = sample(&f);
    f.lib.sync().unwrap();
    // Explorer keeps the old modification time when it moves a file.
    let now = SystemTime::now();
    set_mtime(&a, now - Duration::from_hours(90 * 24));
    std::fs::create_dir_all(f.lib.trash_dir()).unwrap();
    let moved = f.lib.trash_dir().join("a.scln");
    std::fs::rename(&a, &moved).unwrap();
    f.lib.sync().unwrap();
    assert_eq!(f.lib.purge_trash(now).unwrap(), 0);
    assert!(moved.exists());
}

#[test]
fn unreadable_files_in_the_trash_are_left_alone() {
    let f = Fixture::new();
    std::fs::create_dir_all(f.lib.trash_dir()).unwrap();
    let broken = f.lib.trash_dir().join("broken.scln");
    std::fs::write(&broken, b"not a capture").unwrap();
    let now = SystemTime::now();
    set_mtime(&broken, now - Duration::from_hours(90 * 24));
    f.lib.sync().unwrap();
    // No trash time is known for it, so it is never purged, however long it waits.
    assert_eq!(f.lib.purge_trash(now).unwrap(), 0);
    assert_eq!(
        f.lib
            .purge_trash(now + Duration::from_hours(400 * 24))
            .unwrap(),
        0
    );
    assert!(broken.exists());
}

#[test]
fn trashing_is_undone_when_the_trash_time_cannot_be_stamped() {
    let f = Fixture::new();
    let [a, ..] = sample(&f);
    f.lib.sync().unwrap();
    let mut perms = std::fs::metadata(&a).unwrap().permissions();
    perms.set_readonly(true);
    std::fs::set_permissions(&a, perms).unwrap();
    assert!(f.lib.move_to_trash(&a).is_err());
    assert!(a.exists(), "the capture is back where it was");
    assert!(!f.lib.trash_dir().join("a.scln").exists());
    assert_eq!(f.lib.counts().unwrap().trash, 0);
    assert!(f.lib.entry(&a).unwrap().is_some());
    let mut perms = std::fs::metadata(&a).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)] // cleaning up a test file
    perms.set_readonly(false);
    std::fs::set_permissions(&a, perms).unwrap();
}

#[test]
fn concurrent_refreshes_never_keep_an_older_read() {
    let f = Fixture::new();
    let root = f.root();
    let path = capture(&root, "race", "App", "v0", "2026-12-19T11:00:00Z", &[]);
    let lib = Arc::new(f.lib);
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let readers: Vec<_> = (0..3)
        .map(|_| {
            let (lib, stop, path) = (Arc::clone(&lib), Arc::clone(&stop), path.clone());
            std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    lib.refresh_path(&path).unwrap();
                }
            })
        })
        .collect();
    for v in 1..=20 {
        let c = contents("App", &format!("v{v}"), "2026-12-19T11:00:00Z", &[]);
        sc_format::save(&path, &c, &c.base).unwrap();
        lib.refresh_path(&path).unwrap();
    }
    stop.store(true, Ordering::SeqCst);
    for r in readers {
        r.join().unwrap();
    }
    assert_eq!(lib.entry(&path).unwrap().unwrap().window_title, "v20");
    drop(f.dir);
}

#[test]
fn start_up_cleaning_removes_only_our_stale_leftovers() {
    let f = Fixture::new();
    sample(&f);
    let root = f.root();
    let old = SystemTime::now() - Duration::from_hours(1);
    let stale_tmp = root.join(".cap.123-4.scln.part");
    let stale_empty = root.join("reserved.scln");
    let fresh_empty = root.join("fresh.scln");
    let not_ours = root.join(".notes.part");
    for p in [&stale_tmp, &stale_empty, &fresh_empty, &not_ours] {
        std::fs::write(p, b"").unwrap();
    }
    std::fs::write(&stale_tmp, b"partial").unwrap();
    for p in [&stale_tmp, &stale_empty, &not_ours] {
        set_mtime(p, old);
    }
    // A sync (also run by the watcher while the app runs) deletes nothing.
    f.lib.sync().unwrap();
    assert!(stale_tmp.exists() && stale_empty.exists());
    f.lib.clean_leftovers();
    f.lib.sync().unwrap();
    assert!(!stale_tmp.exists() && !stale_empty.exists());
    assert!(fresh_empty.exists(), "a save may be in progress");
    assert!(not_ours.exists(), "not our naming scheme");
    assert_eq!(f.lib.counts().unwrap().all, 3);
}

#[cfg(windows)]
#[test]
fn paths_match_case_insensitively_on_windows() {
    let f = Fixture::new();
    let [a, ..] = sample(&f);
    f.lib.sync().unwrap();
    let upper = PathBuf::from(a.to_string_lossy().to_uppercase());
    assert!(same_path(&a, &upper));
    let e = f.lib.entry(&upper).unwrap().unwrap();
    assert_eq!(e.path, a, "the path keeps the file system's spelling");
    // Refreshing under another spelling updates the same row.
    f.lib.refresh_path(&upper).unwrap();
    assert_eq!(f.lib.counts().unwrap().all, 3);
    // Verbatim prefixes and separator spellings name the same file.
    let verbatim = PathBuf::from(format!(r"\\?\{}", a.display()));
    assert!(same_path(&a, &verbatim));
    let slashes = PathBuf::from(a.to_string_lossy().replace('\\', "//"));
    assert!(same_path(&a, &slashes));
    assert!(same_path(
        &f.lib.entry(&verbatim).unwrap().unwrap().path,
        &a
    ));
}

#[cfg(windows)]
#[test]
fn names_compare_as_ntfs_upper_cases_them() {
    // Final and medial sigma upper-case alike; the Kelvin sign is not the letter k.
    assert!(same_path(Path::new("ΟΔΟΣ.scln"), Path::new("οδος.scln")));
    assert!(same_path(Path::new("οδοσ.scln"), Path::new("ΟΔΟς.scln")));
    assert!(!same_path(Path::new("\u{212A}.scln"), Path::new("k.scln")));
    assert!(same_path(Path::new("ÄBC.scln"), Path::new("äbc.SCLN")));
    // Characters outside the BMP are not folded (NTFS folds UTF-16 units).
    assert!(!same_path(
        Path::new("\u{10428}.scln"),
        Path::new("\u{10400}.scln")
    ));
    assert!(same_path(Path::new(r"C:\a\\b\"), Path::new("c:/A/b")));
}

#[test]
fn an_index_with_old_path_keys_is_refilled_without_duplicates() {
    let f = Fixture::new();
    sample(&f);
    f.lib.sync().unwrap();
    let root = f.root();
    let db = f.db();
    drop(f.lib);
    {
        // Pretend the index is a version 2 one with lower-cased keys.
        let conn = Connection::open(&db).unwrap();
        conn.execute("UPDATE captures SET path_key = lower(path_key)", [])
            .unwrap();
        conn.pragma_update(None, "user_version", 2).unwrap();
    }
    let lib = Library::open(&root, &db).unwrap();
    assert_eq!(lib.counts().unwrap().all, 0, "old rows dropped");
    assert_eq!(lib.sync().unwrap().indexed, 3);
    assert_eq!(lib.counts().unwrap().all, 3);
}

#[test]
fn name_sort_uses_the_shown_title_with_unicode_case() {
    let f = Fixture::new();
    let root = f.root();
    // SQLite's ASCII-only `lower` would put "ÁBZ" before "ába".
    capture(&root, "z", "App", "ÁBZ", "2026-12-01T00:00:00Z", &[]);
    capture(&root, "y", "App", "ába", "2026-12-02T00:00:00Z", &[]);
    capture(&root, "x", "App", "Zebra", "2026-12-03T00:00:00Z", &[]);
    // A blank title shows (and sorts by) the file name.
    capture(&root, "m-file", "App", "   ", "2026-12-04T00:00:00Z", &[]);
    f.lib.sync().unwrap();
    let q = Query {
        sort: Sort::Name,
        ..Query::default()
    };
    assert_eq!(search(&f.lib, q.clone()), ["m-file", "x", "y", "z"]);
    let q = Query {
        limit: Some(2),
        ..q
    };
    assert_eq!(
        search(&f.lib, q),
        ["m-file", "x"],
        "the limit applies after sorting"
    );
}

#[test]
fn tags_with_odd_spacing_in_the_file_can_be_removed() {
    let f = Fixture::new();
    let a = capture(
        &f.root(),
        "a",
        "App",
        "T",
        "2026-12-01T00:00:00Z",
        &["  Needs   Review ", "ok"],
    );
    f.lib.sync().unwrap();
    let e = f.lib.entry(&a).unwrap().unwrap();
    assert_eq!(e.tags, ["Needs Review", "ok"], "listed normalised");
    // Adding the listed name again does not duplicate it.
    f.lib.add_tag(&a, "needs review").unwrap();
    assert_eq!(
        sc_format::read_summary(&a)
            .unwrap()
            .document
            .metadata
            .tags
            .len(),
        2
    );
    f.lib.remove_tag(&a, "Needs Review").unwrap();
    assert_eq!(f.lib.entry(&a).unwrap().unwrap().tags, ["ok"]);
    assert_eq!(
        sc_format::read_summary(&a).unwrap().document.metadata.tags,
        ["ok"]
    );
    // A blank tag removes nothing.
    f.lib.remove_tag(&a, "  ").unwrap();
    assert_eq!(f.lib.entry(&a).unwrap().unwrap().tags, ["ok"]);
}

/// Index, search and count timings with 5000 captures.
#[test]
#[ignore = "manual: prints timings; run with --nocapture"]
fn five_thousand_captures() {
    let f = Fixture::new();
    let root = f.root();
    let first = capture(
        &root,
        "c0",
        "Edge",
        "Page 0",
        "2026-12-19T11:00:00Z",
        &["a", "b"],
    );
    for i in 1..5000 {
        std::fs::copy(&first, root.join(format!("c{i}.scln"))).unwrap();
    }
    let t = Instant::now();
    assert_eq!(f.lib.sync().unwrap().indexed, 5000);
    println!("sync 5000: {:?}", t.elapsed());
    let t = Instant::now();
    assert_eq!(f.lib.search(&Query::default()).unwrap().len(), 5000);
    println!("search all: {:?}", t.elapsed());
    let t = Instant::now();
    f.lib.search(&text("page edge")).unwrap();
    println!("text search: {:?}", t.elapsed());
    let t = Instant::now();
    f.lib.counts().unwrap();
    println!("counts: {:?}", t.elapsed());
    let t = Instant::now();
    f.lib.entry(&first).unwrap().unwrap();
    println!("entry: {:?}", t.elapsed());
    let t = Instant::now();
    assert_eq!(f.lib.sync().unwrap().unchanged, 5000);
    println!("sync unchanged: {:?}", t.elapsed());
}
