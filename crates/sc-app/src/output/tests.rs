use super::pending::{MAX_UNSAVED_BYTES, export_bytes};
use super::*;
use image::GenericImageView as _;
use sc_core::{Object, ObjectKind, Rect, Size};
use std::sync::mpsc::channel;
use std::time::Instant;

fn t() -> jiff::civil::DateTime {
    jiff::civil::date(2026, 3, 7).at(9, 5, 2, 0)
}

/// A worker on a temp library folder and index (never the real ones).
fn worker(dir: &Path) -> Worker {
    let root = dir.join("lib");
    let lib = Library::open(&root, &dir.join("db/library.db")).unwrap();
    Worker::new(FontBook::bundled(), false, Some(root), Some(Arc::new(lib)))
}

/// An export of `contents`; its `seq` is `generation` (tests set another when needed).
fn export_of(contents: &Contents, path: Option<PathBuf>, generation: u64) -> Export {
    Export {
        doc: contents.document.clone(),
        image: Arc::clone(&contents.base),
        base_png: Arc::clone(&contents.base_png),
        assets: contents.assets.clone(),
        path,
        name: "cap".into(),
        generation,
        version: None,
        seq: generation,
    }
}

/// An export of a document as the editor would make it after opening `opened`.
fn export_opened(opened: &Opened, generation: u64) -> Export {
    Export {
        version: opened.version.clone(),
        ..export_of(&opened.contents, opened.path.clone(), generation)
    }
}

fn highlight(x: f32) -> Object {
    Object::new(ObjectKind::Highlight {
        rect: Rect::new(x, 0.0, 2.0, 2.0),
    })
}

fn scln_files(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "scln"))
        .collect();
    v.sort();
    v
}

fn capture_job() -> CaptureJob {
    let mut doc = Document::new(Size::new(6, 4));
    doc.metadata.app_name = "Notepad".into();
    CaptureJob {
        id: 1,
        image: RgbaImage::from_pixel(6, 4, image::Rgba([9, 8, 7, 255])),
        doc,
        stem: file_stem(&t()),
    }
}

#[test]
fn local_time_is_close_to_now() {
    let now = std::time::SystemTime::now();
    let local = local_time(now);
    let utc = jiff::Timestamp::try_from(now).unwrap();
    // Every real time zone is within ±14 h of UTC.
    let diff = local.duration_since(jiff::tz::TimeZone::UTC.to_datetime(utc));
    assert!(diff.as_secs().abs() <= 14 * 3600);
}

#[test]
fn stem_is_zero_padded_date_and_time() {
    assert_eq!(file_stem(&t()), "2026-03-07_09-05-02");
}

#[test]
fn captures_are_saved_as_scln_and_indexed_before_opening() {
    let dir = tempfile::tempdir().unwrap();
    let w = worker(dir.path());
    let a = w.run(Job::Capture(capture_job()));
    let b = w.run(Job::Capture(capture_job()));
    let pa = a.opened.unwrap().path.unwrap();
    let pb = b.opened.unwrap().path.unwrap();
    assert_eq!(pa.file_name().unwrap(), "2026-03-07_09-05-02.scln");
    assert_eq!(pb.file_name().unwrap(), "2026-03-07_09-05-02_2.scln");
    let back = sc_format::read(&pa).unwrap();
    assert_eq!(back.document.metadata.app_name, "Notepad");
    assert_eq!(back.base.get_pixel(0, 0).0, [9, 8, 7, 255]);
    let lib = w.library.as_ref().unwrap();
    assert_eq!(lib.counts().unwrap().all, 2, "indexed straight away");
}

#[test]
fn a_capture_that_cannot_be_saved_still_opens() {
    let w = Worker::new(FontBook::bundled(), false, None, None);
    let done = w.run(Job::Capture(capture_job()));
    assert_eq!(
        done.capture,
        Some(1),
        "reported, so it stops counting as in flight"
    );
    let opened = done.opened.unwrap();
    assert!(opened.path.is_none());
    assert!(done.message.contains("Failed saving"), "{}", done.message);
}

#[test]
fn saves_write_back_into_the_same_file_and_keep_library_tags() {
    let dir = tempfile::tempdir().unwrap();
    let w = worker(dir.path());
    let opened = w.run(Job::Capture(capture_job())).opened.unwrap();
    let path = opened.path.clone().unwrap();
    let lib = w.library.as_ref().unwrap();
    // The library tags the file while the editor has it open.
    lib.add_tag(&path, "bug").unwrap();
    // A tag change rewrites the file but not its annotations: the save replaces it.
    let mut export = export_opened(&opened, 3);
    export.doc.objects.push(Object::new(ObjectKind::Highlight {
        rect: Rect::new(0.0, 0.0, 2.0, 2.0),
    }));
    let done = w.run(Job::Save(export.clone()));
    let saved = done.saved.unwrap();
    assert_eq!((saved.generation, &saved.path), (3, &path));
    assert_eq!(saved.doc, export.doc);
    let back = sc_format::read(&path).unwrap();
    assert_eq!(back.document.objects, export.doc.objects);
    assert_eq!(back.document.metadata.tags, ["bug"]);
    assert_eq!(lib.entry(&path).unwrap().unwrap().annotations, 1);
    let files = std::fs::read_dir(w.dir.as_ref().unwrap()).unwrap().count();
    assert_eq!(files, 1, "no new file, no temp files");
}

#[test]
fn unsaved_documents_save_as_new_library_files() {
    let dir = tempfile::tempdir().unwrap();
    let w = worker(dir.path());
    let c = Contents::new(Document::new(Size::new(3, 3)), RgbaImage::new(3, 3)).unwrap();
    let done = w.run(Job::Save(export_of(&c, None, 1)));
    let path = done.saved.unwrap().path;
    assert_eq!(path.file_name().unwrap(), "cap.scln");
    sc_format::read(&path).unwrap();
}

#[test]
fn failed_saves_report_their_generation() {
    let dir = tempfile::tempdir().unwrap();
    let w = worker(dir.path());
    let c = Contents::new(Document::new(Size::new(3, 3)), RgbaImage::new(3, 3)).unwrap();
    let mut export = export_of(&c, None, 7);
    // The image does not match the document: rendering fails cleanly, nothing is written.
    export.image = Arc::new(RgbaImage::new(4, 4));
    let done = w.run(Job::Save(export));
    assert_eq!(done.failed_save, Some(7));
    assert!(done.saved.is_none());
    assert_eq!(
        std::fs::read_dir(w.dir.as_ref().unwrap()).unwrap().count(),
        0
    );
}

#[test]
fn pending_saves_are_kept_until_written_and_follow_moves() {
    let c = Contents::new(Document::new(Size::new(1, 1)), RgbaImage::new(1, 1)).unwrap();
    let mut p = PendingSaves::default();
    p.track(export_of(&c, Some("a.scln".into()), 1));
    p.track(export_of(&c, Some("b.scln".into()), 2));
    assert!(!p.finished(&Done::default()));
    let failed = Done {
        failed_save: Some(1),
        ..Done::default()
    };
    assert!(p.finished(&failed));
    assert_eq!(p.failed_count(), 1);
    p.retarget(Path::new("a.scln"), Path::new("Trash/a.scln"));
    let again = p.retry();
    assert_eq!(again[0].path.as_deref(), Some(Path::new("Trash/a.scln")));
    assert_eq!(p.failed_count(), 0);
    for g in [1, 2] {
        p.finished(&saved(&c, g, g));
    }
    assert!(p.is_empty());
}

fn saved(c: &Contents, generation: u64, seq: u64) -> Done {
    Done {
        saved: Some(Saved {
            generation,
            doc: c.document.clone(),
            path: PathBuf::new(),
            version: String::new(),
            seq,
        }),
        ..Done::default()
    }
}

#[test]
fn newer_saves_of_a_document_supersede_older_failed_ones() {
    let c = Contents::new(Document::new(Size::new(1, 1)), RgbaImage::new(1, 1)).unwrap();
    let mut p = PendingSaves::default();
    let old = export_of(&c, None, 4);
    p.track_failed(old.clone());
    let newer = Export {
        seq: 9,
        ..old.clone()
    };
    p.track(newer);
    assert_eq!(
        p.failed_count(),
        0,
        "the newer save replaces the failed one"
    );
    // An older save failing after a newer one was queued is not kept either.
    let mut p = PendingSaves::default();
    p.track(old.clone());
    p.track(Export { seq: 9, ..old });
    let failed = Done {
        failed_save: Some(4),
        ..Done::default()
    };
    assert!(!p.finished(&failed));
    assert_eq!(p.failed_count(), 0);
    p.finished(&saved(&c, 4, 9));
    assert!(p.is_empty());
}

#[test]
fn a_stale_save_never_replaces_newer_edits_in_its_file() {
    let dir = tempfile::tempdir().unwrap();
    let w = worker(dir.path());
    let opened = w.run(Job::Capture(capture_job())).opened.unwrap();
    let path = opened.path.clone().unwrap();
    // Edits made before the file was opened again elsewhere (a save that failed, retried
    // later), and the newer edits saved from the reopened document. Both saves happen
    // within one file-time tick, so only the content can tell them apart.
    let mut stale = export_opened(&opened, 2);
    stale.doc.objects.push(highlight(0.0));
    let mut newer = export_opened(&opened, 3);
    newer.doc.objects = vec![highlight(1.0), highlight(2.0)];
    let saved_newer = w.run(Job::Save(newer.clone())).saved.unwrap();
    assert_eq!(saved_newer.path, path);
    let done = w.run(Job::Save(stale.clone()));
    assert!(
        done.message.contains("changed elsewhere"),
        "{}",
        done.message
    );
    let saved_stale = done.saved.unwrap();
    assert_ne!(saved_stale.path, path, "saved as a new capture");
    assert_eq!(
        sc_format::read(&path).unwrap().document.objects,
        newer.doc.objects
    );
    assert_eq!(
        sc_format::read(&saved_stale.path).unwrap().document.objects,
        stale.doc.objects
    );
    // Later saves of the stale document go to its new file, not another one.
    let again = w.run(Job::Save(Export { seq: 20, ..stale })).saved.unwrap();
    assert_eq!(again.path, saved_stale.path);
    assert_eq!(scln_files(w.dir.as_ref().unwrap()).len(), 2);
}

#[test]
fn a_file_changed_while_its_save_was_encoding_is_not_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = worker(dir.path());
    let opened = w.run(Job::Capture(capture_job())).opened.unwrap();
    let path = opened.path.clone().unwrap();
    let old_id = opened.contents.document.id;
    let mut edited = export_opened(&opened, 2);
    edited.doc.objects.push(highlight(0.0));
    // Another program (a second instance, OneDrive) rewrites the file after it was checked.
    w.before_replace = Some(|p: &Path| std::fs::write(p, b"written elsewhere").unwrap());
    let done = w.run(Job::Save(edited.clone()));
    assert!(
        done.message.contains("changed elsewhere"),
        "{}",
        done.message
    );
    assert_eq!(std::fs::read(&path).unwrap(), b"written elsewhere");
    let saved = done.saved.unwrap();
    assert_ne!(saved.path, path, "saved as a new capture");
    let back = sc_format::read(&saved.path).unwrap();
    assert_eq!(back.document.objects, edited.doc.objects);
    assert!(back.document.id.is_some() && back.document.id != old_id);
    // The id written is reported back for the editor to take on.
    assert_eq!(saved.doc.id, back.document.id);
    // Without a change, the same document's next save replaces its new file.
    w.before_replace = None;
    let again = Export {
        seq: 3,
        path: Some(saved.path.clone()),
        version: Some(saved.version),
        doc: saved.doc,
        ..edited
    };
    assert_eq!(w.run(Job::Save(again)).saved.unwrap().path, saved.path);
}

/// Saves an edit of a fresh capture while `hook` changes its file just before the replace.
/// The capture's entries are all stored, so a same-length edit keeps the file's length.
/// Returns the result, the capture's path and its bytes after `hook` ran.
fn save_while(hook: fn(&Path)) -> (Done, PathBuf, Option<Vec<u8>>) {
    let dir = tempfile::tempdir().unwrap();
    let mut w = worker(dir.path());
    let opened = w.run(Job::Capture(capture_job())).opened.unwrap();
    let path = opened.path.clone().unwrap();
    let stored =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    edit_entry_as(&path, sc_format::METADATA, stored, |d| d);
    let mut edited = export_opened(&opened, 2);
    edited.doc.objects.push(highlight(0.0));
    w.before_replace = Some(hook);
    let done = w.run(Job::Save(edited));
    let after = std::fs::read(&path).ok();
    if let Some(saved) = &done.saved {
        assert_ne!(saved.path, path, "saved as a new capture");
        assert!(saved.path.exists());
    }
    // The temp folder goes with `dir`; the results are all in memory.
    (done, path, after)
}

/// Sets `path`'s modification time.
fn set_modified(path: &Path, t: std::time::SystemTime) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(t)
        .unwrap();
}

#[test]
fn a_change_that_keeps_the_files_length_and_time_is_not_replaced() {
    // Another program changes the metadata in place (same length), then restores the
    // modification time (a sync tool, or a 2-second FAT32 timestamp).
    let (done, _, after) = save_while(|p| {
        let before = std::fs::metadata(p).unwrap();
        let stored = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        edit_entry_as(p, sc_format::METADATA, stored, |d| {
            let json = String::from_utf8(d).unwrap();
            assert!(json.contains("Notepad"), "{json}");
            json.replace("Notepad", "Wordpad").into_bytes()
        });
        set_modified(p, before.modified().unwrap());
        assert_eq!(
            file_stamp(p),
            Some((before.len(), before.modified().unwrap()))
        );
    });
    assert!(
        done.message.contains("changed elsewhere"),
        "{}",
        done.message
    );
    assert!(done.saved.is_some());
    let after = after.unwrap();
    let tmp = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(tmp.path(), &after).unwrap();
    let kept = sc_format::read_summary(tmp.path()).unwrap();
    assert_eq!(
        kept.document.metadata.app_name, "Wordpad",
        "the other change is kept"
    );
}

#[test]
fn a_file_whose_time_alone_changed_is_not_replaced() {
    let (done, _, _) = save_while(|p| {
        let t = std::fs::metadata(p).unwrap().modified().unwrap();
        set_modified(p, t + Duration::from_secs(2));
    });
    assert!(
        done.message.contains("changed elsewhere"),
        "{}",
        done.message
    );
    assert!(done.saved.is_some());
}

#[test]
fn a_file_that_cannot_be_checked_again_is_not_replaced_and_says_why() {
    let (done, _, after) = save_while(|p| std::fs::remove_file(p).unwrap());
    assert!(
        done.message
            .contains("could not be read to check it was unchanged"),
        "{}",
        done.message
    );
    assert!(done.saved.is_some());
    assert!(after.is_none(), "nothing recreated at the old path");
}

#[test]
fn a_stopped_worker_fails_waiting_saves_and_counts_lost_captures() {
    let c = Contents::new(Document::new(Size::new(1, 1)), RgbaImage::new(1, 1)).unwrap();
    let mut p = PendingSaves::default();
    // Two saves of one document and one of another wait for results; a capture is in
    // flight. The worker dies: no result will ever come.
    p.track(Export {
        seq: 1,
        ..export_of(&c, None, 7)
    });
    p.track(Export {
        seq: 2,
        ..export_of(&c, None, 7)
    });
    p.track(export_of(&c, None, 8));
    p.track_capture(5, 1000);
    p.saving_stopped();
    assert_eq!(p.failed_count(), 2, "the newest save of each document");
    let again = p.retry();
    assert_eq!(
        again.iter().map(|e| e.seq).collect::<Vec<_>>(),
        [2, 8],
        "offered again, not waiting forever"
    );
    for e in &again {
        p.unsent(e.seq);
    }
    let why = p.refusal().unwrap();
    assert!(why.contains("2 capture(s) or earlier edits"), "{why}");
    assert!(
        why.contains("1 capture(s) still being saved were lost"),
        "{why}"
    );
    assert!(!p.is_empty(), "the failed saves are still kept");
    // The capture's result was already on its way after all: it is not lost.
    p.finished(&Done {
        capture: Some(5),
        ..Done::default()
    });
    let why = p.refusal().unwrap();
    assert!(!why.contains("were lost"), "{why}");

    // A worker that panics is seen as stopped before anything else is sent.
    let dir = tempfile::tempdir().unwrap();
    let saver = spawn_saver(worker(dir.path()), |_| panic!("worker crashed (test)"));
    assert!(saver.is_alive());
    let file = dir.path().join("none.scln");
    assert!(saver.send(Job::Library(LibraryOp::Favorite(file, true))));
    let deadline = Instant::now() + Duration::from_secs(30);
    while saver.is_alive() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!saver.is_alive());
}

#[test]
fn a_save_that_cannot_be_sent_is_failed_again_and_captures_say_why() {
    let c = Contents::new(Document::new(Size::new(1, 1)), RgbaImage::new(1, 1)).unwrap();
    let mut p = PendingSaves::default();
    p.track_failed(export_of(&c, None, 4));
    assert!(p.refusal().is_none());
    let again = p.retry();
    assert_eq!(p.failed_count(), 0);
    // The worker has stopped: the send fails.
    p.saving_stopped();
    p.unsent(again[0].seq);
    assert_eq!(p.failed_count(), 1, "kept for retry, not waiting forever");
    let why = p.refusal().unwrap();
    assert!(why.contains("Saving is unavailable"), "{why}");
    // A stopped saver refuses every send.
    let mut saver = spawn_saver(Worker::new(FontBook::bundled(), false, None, None), drop);
    assert!(saver.finish(Duration::from_secs(10)));
    assert!(!saver.send(Job::Shutdown));
}

#[test]
fn quick_saves_of_one_document_replace_its_file() {
    let dir = tempfile::tempdir().unwrap();
    let w = worker(dir.path());
    let opened = w.run(Job::Capture(capture_job())).opened.unwrap();
    let path = opened.path.clone().unwrap();
    // Two saves sent before the first reports back: both carry the version the document
    // was opened with, but the second is not a stale one.
    let mut first = export_opened(&opened, 2);
    first.doc.objects.push(highlight(0.0));
    let mut second = Export {
        seq: 3,
        ..first.clone()
    };
    second.doc.objects.push(highlight(1.0));
    assert_eq!(w.run(Job::Save(first)).saved.unwrap().path, path);
    let done = w.run(Job::Save(second.clone()));
    assert_eq!(done.saved.unwrap().path, path, "{}", done.message);
    assert_eq!(
        scln_files(w.dir.as_ref().unwrap()),
        std::slice::from_ref(&path)
    );
    assert_eq!(
        sc_format::read(&path).unwrap().document.objects,
        second.doc.objects
    );
}

#[test]
fn several_saves_after_the_file_was_deleted_make_one_new_capture() {
    let dir = tempfile::tempdir().unwrap();
    let w = worker(dir.path());
    let root = w.dir.clone().unwrap();
    let opened = w.run(Job::Capture(capture_job())).opened.unwrap();
    let path = opened.path.clone().unwrap();
    let (tx, rx) = channel();
    let mut saver = spawn_saver(w.clone(), move |d| {
        let _ = tx.send(d);
    });
    std::fs::remove_file(&path).unwrap();
    for seq in 1..=3 {
        let mut e = export_opened(&opened, 2);
        e.seq = seq;
        e.doc.objects.push(highlight(0.0));
        assert!(saver.send(Job::Save(e)));
    }
    assert!(saver.finish(Duration::from_secs(60)));
    let paths: Vec<PathBuf> = rx.try_iter().map(|d| d.saved.unwrap().path).collect();
    assert_eq!(paths.len(), 3);
    assert!(paths.iter().all(|p| *p == paths[0]));
    assert_eq!(
        scln_files(&root),
        std::slice::from_ref(&paths[0]),
        "exactly one new file"
    );
    // The new file moved to the trash: later saves follow it there.
    w.run(Job::Library(LibraryOp::Trash(paths[0].clone())));
    let mut e = export_opened(&opened, 2);
    e.seq = 4;
    let trashed = w.run(Job::Save(e)).saved.unwrap().path;
    assert!(
        trashed.starts_with(root.join("Trash")),
        "{}",
        trashed.display()
    );
    assert_eq!(scln_files(&root), Vec::<PathBuf>::new());
}

#[test]
fn library_jobs_change_the_file_and_report_moves() {
    let dir = tempfile::tempdir().unwrap();
    let w = worker(dir.path());
    let path = w
        .run(Job::Capture(capture_job()))
        .opened
        .unwrap()
        .path
        .unwrap();
    w.run(Job::Library(LibraryOp::AddTag(path.clone(), "docs".into())));
    w.run(Job::Library(LibraryOp::Favorite(path.clone(), true)));
    let meta = sc_format::read_summary(&path).unwrap().document.metadata;
    assert_eq!(meta.tags, ["docs"]);
    assert!(meta.favorite);
    let done = w.run(Job::Library(LibraryOp::Trash(path.clone())));
    let (from, to) = done.moved.unwrap();
    assert_eq!(from, path);
    assert!(to.starts_with(w.dir.as_ref().unwrap().join("Trash")));
    let done = w.run(Job::Library(LibraryOp::Restore(to)));
    assert_eq!(done.moved.unwrap().1, path);
    // Exporting a library capture's render to an image file.
    let dest = dir.path().join("out.jpg");
    let done = w.run(Job::ExportFile {
        src: path,
        dest: dest.clone(),
    });
    assert!(done.message.starts_with("Saved"), "{}", done.message);
    assert_eq!(image::open(&dest).unwrap().dimensions(), (6, 4));
}

/// Rewrites the `.scln` at `path` with `flattened.png` replaced by `flat` (or dropped).
fn replace_flattened(path: &Path, flat: Option<&[u8]>) {
    use std::io::Read as _;
    let bytes = std::fs::read(path).unwrap();
    let mut src = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for i in 0..src.len() {
        let mut e = src.by_index(i).unwrap();
        let name = e.name().unwrap().into_owned();
        let mut data = Vec::new();
        e.read_to_end(&mut data).unwrap();
        let data = if name == sc_format::FLATTENED {
            match flat {
                Some(f) => f.to_vec(),
                None => continue,
            }
        } else {
            data
        };
        out.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        out.write_all(&data).unwrap();
    }
    std::fs::write(path, out.finish().unwrap().into_inner()).unwrap();
}

#[test]
fn exports_render_the_document_when_flattened_png_is_missing_or_broken() {
    let dir = tempfile::tempdir().unwrap();
    let w = worker(dir.path());
    let path = w
        .run(Job::Capture(capture_job()))
        .opened
        .unwrap()
        .path
        .unwrap();
    for flat in [None, Some(&b"not a png"[..])] {
        replace_flattened(&path, flat);
        let dest = dir.path().join("out.png");
        let done = w.run(Job::ExportFile {
            src: path.clone(),
            dest: dest.clone(),
        });
        assert!(done.message.starts_with("Saved"), "{}", done.message);
        let img = image::open(&dest).unwrap().to_rgba8();
        assert_eq!(img.dimensions(), (6, 4));
        assert_eq!(img.get_pixel(0, 0).0, [9, 8, 7, 255]);
        let done = w.run(Job::CopyFile(path.clone()));
        assert_eq!(done.message, "Copied to the clipboard");
    }
}

/// Rewrites `manifest.json` of the `.scln` at `path` without its `renderer` stamp, as an older
/// build would leave it.
fn drop_renderer_stamp(path: &Path) {
    use std::io::Read as _;
    let bytes = std::fs::read(path).unwrap();
    let mut src = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for i in 0..src.len() {
        let mut e = src.by_index(i).unwrap();
        let name = e.name().unwrap().into_owned();
        let mut data = Vec::new();
        e.read_to_end(&mut data).unwrap();
        if name == sc_format::MANIFEST {
            let mut v: serde_json::Value = serde_json::from_slice(&data).unwrap();
            assert!(v.as_object_mut().unwrap().remove("renderer").is_some());
            data = serde_json::to_vec(&v).unwrap();
        }
        out.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        out.write_all(&data).unwrap();
    }
    std::fs::write(path, out.finish().unwrap().into_inner()).unwrap();
}

#[test]
fn a_flattened_png_without_the_renderer_stamp_is_not_trusted_when_a_blur_is_present() {
    let dir = tempfile::tempdir().unwrap();
    let w = worker(dir.path());
    let mut job = capture_job();
    job.doc
        .objects
        .push(sc_core::Object::new(sc_core::ObjectKind::Blur {
            rect: sc_core::Rect::new(1.0, 1.0, 3.0, 2.0),
            radius: 10.0,
            pixelate: false,
        }));
    let path = w.run(Job::Capture(job)).opened.unwrap().path.unwrap();
    // A stamped file's stored render is used as it is.
    let fake = RgbaImage::from_pixel(6, 4, image::Rgba([1, 2, 3, 255]));
    let png = sc_render::encode(&fake, ExportFormat::Png).unwrap();
    replace_flattened(&path, Some(&png));
    assert_eq!(
        w.read_flattened(&path).unwrap().get_pixel(0, 0).0,
        [1, 2, 3, 255]
    );
    // Without the stamp, a document with a blur is rendered again.
    drop_renderer_stamp(&path);
    assert_eq!(sc_format::read_flattened(&path).unwrap(), None);
    assert_eq!(sc_format::read_thumbnail(&path).unwrap(), None);
    assert_eq!(
        w.read_flattened(&path).unwrap().get_pixel(0, 0).0,
        [9, 8, 7, 255]
    );
}

#[test]
fn an_unstamped_file_with_nothing_the_old_renderer_got_wrong_keeps_its_renders() {
    let dir = tempfile::tempdir().unwrap();
    let w = worker(dir.path());
    let mut job = capture_job();
    job.doc
        .objects
        .push(sc_core::Object::new(sc_core::ObjectKind::Line {
            start: sc_core::Point::new(1.0, 1.0),
            end: sc_core::Point::new(3.0, 2.0),
        }));
    let path = w.run(Job::Capture(job)).opened.unwrap().path.unwrap();
    let fake = RgbaImage::from_pixel(6, 4, image::Rgba([1, 2, 3, 255]));
    let png = sc_render::encode(&fake, ExportFormat::Png).unwrap();
    replace_flattened(&path, Some(&png));
    drop_renderer_stamp(&path);
    assert!(sc_format::read_thumbnail(&path).unwrap().is_some());
    assert_eq!(
        w.read_flattened(&path).unwrap().get_pixel(0, 0).0,
        [1, 2, 3, 255]
    );
}

#[test]
fn an_unstamped_file_with_a_kind_the_old_renderer_drew_differently_is_rendered_again() {
    let dir = tempfile::tempdir().unwrap();
    let w = worker(dir.path());
    let mut job = capture_job();
    job.doc
        .objects
        .push(sc_core::Object::new(sc_core::ObjectKind::Highlight {
            rect: sc_core::Rect::new(1.0, 1.0, 3.0, 2.0),
        }));
    let path = w.run(Job::Capture(job)).opened.unwrap().path.unwrap();
    drop_renderer_stamp(&path);
    assert_eq!(sc_format::read_flattened(&path).unwrap(), None);
    assert_eq!(sc_format::read_thumbnail(&path).unwrap(), None);
}

#[test]
fn clipboard_copy_fills_gaps_with_black() {
    let mut img = RgbaImage::from_pixel(2, 1, image::Rgba([200, 100, 50, 255]));
    assert!(matches!(opaque_for_clipboard(&img), Cow::Borrowed(_)));
    img.put_pixel(1, 0, image::Rgba([0, 0, 0, 0]));
    let out = opaque_for_clipboard(&img);
    assert_eq!(out.get_pixel(0, 0).0, [200, 100, 50, 255]);
    assert_eq!(out.get_pixel(1, 0).0, [0, 0, 0, 255]);
}

#[test]
fn save_as_writes_each_format_and_replaces_existing_files() {
    let dir = tempfile::tempdir().unwrap();
    let img = RgbaImage::from_pixel(4, 3, image::Rgba([10, 20, 30, 255]));
    for ext in ["png", "jpg", "webp", "bmp"] {
        let path = dir.path().join(format!("out.{ext}"));
        save_as(&img, &path).unwrap();
        save_as(&img, &path).unwrap();
        assert_eq!(image::open(&path).unwrap().dimensions(), (4, 3), "{ext}");
    }
    assert!(save_as(&img, &dir.path().join("out.gif")).is_err());
    assert_eq!(
        std::fs::read_dir(dir.path()).unwrap().count(),
        4,
        "no temp files left"
    );
}

#[test]
fn quick_export_writes_a_png_next_to_the_captures() {
    let dir = tempfile::tempdir().unwrap();
    let w = worker(dir.path());
    let c = Contents::new(Document::new(Size::new(3, 2)), RgbaImage::new(3, 2)).unwrap();
    let done = w.run(Job::QuickExport(export_of(&c, None, 1)));
    assert!(done.message.starts_with("Exported"), "{}", done.message);
    let png = w.dir.as_ref().unwrap().join("cap_edited.png");
    assert_eq!(image::open(png).unwrap().dimensions(), (3, 2));
    // A PNG in the library folder is not a capture: it is not indexed.
    let lib = w.library.as_ref().unwrap();
    lib.sync().unwrap();
    assert_eq!(lib.counts().unwrap().all, 0);
}

#[test]
fn unsaved_documents_saved_twice_keep_one_file() {
    let dir = tempfile::tempdir().unwrap();
    let w = worker(dir.path());
    let c = Contents::new(Document::new(Size::new(3, 3)), RgbaImage::new(3, 3)).unwrap();
    let a = w.run(Job::Save(export_of(&c, None, 4))).saved.unwrap().path;
    let b = w.run(Job::Save(export_of(&c, None, 4))).saved.unwrap().path;
    assert_eq!(a, b);
    let other = w.run(Job::Save(export_of(&c, None, 5))).saved.unwrap().path;
    assert_ne!(a, other, "another document gets its own file");
}

#[test]
fn an_older_save_sent_after_a_newer_one_is_skipped() {
    // A fresh capture whose file could not be written (S1, kept for retry), then edits
    // saved (S3), which create file B; Retry then sends S1 behind S3.
    let dir = tempfile::tempdir().unwrap();
    let w = worker(dir.path());
    let job = capture_job();
    let c = Contents::new(job.doc, job.image).unwrap();
    let s1 = Export {
        seq: 1,
        ..export_of(&c, None, 5)
    };
    let mut s3 = Export {
        seq: 3,
        ..export_of(&c, None, 5)
    };
    s3.doc.objects.push(highlight(1.0));
    let b = w.run(Job::Save(s3.clone())).saved.unwrap().path;
    let done = w.run(Job::Save(s1));
    assert!(done.saved.is_none() && done.failed_save.is_none());
    assert_eq!(done.superseded_save, Some(1), "{}", done.message);
    assert_eq!(
        sc_format::read(&b).unwrap().document.objects,
        s3.doc.objects,
        "B keeps the newer edits"
    );
    assert_eq!(
        scln_files(w.dir.as_ref().unwrap()),
        std::slice::from_ref(&b)
    );
    // A newer save still replaces B.
    let mut s4 = Export { seq: 4, ..s3 };
    s4.doc.objects.push(highlight(3.0));
    assert_eq!(w.run(Job::Save(s4.clone())).saved.unwrap().path, b);
    assert_eq!(sc_format::read(&b).unwrap().document.objects.len(), 2);
}

#[test]
fn a_move_never_redirects_saves_of_another_file_at_its_old_path() {
    let dir = tempfile::tempdir().unwrap();
    let w = worker(dir.path());
    let a = w
        .run(Job::Capture(capture_job()))
        .opened
        .unwrap()
        .path
        .unwrap();
    let trashed = w
        .run(Job::Library(LibraryOp::Trash(a.clone())))
        .moved
        .unwrap()
        .1;
    // A new capture takes the free name, then the old one is restored beside it.
    let x = w.run(Job::Capture(capture_job())).opened.unwrap();
    assert_eq!(x.path.as_ref(), Some(&a));
    let restored = w
        .run(Job::Library(LibraryOp::Restore(trashed)))
        .moved
        .unwrap()
        .1;
    assert!(!sc_library::same_path(&restored, &a));
    let before = std::fs::read(&restored).unwrap();
    let mut e = export_opened(&x, 7);
    e.doc.objects.push(highlight(1.0));
    let done = w.run(Job::Save(e.clone()));
    assert_eq!(done.saved.unwrap().path, a, "{}", done.message);
    assert_eq!(sc_format::read(&a).unwrap().document.objects, e.doc.objects);
    assert_eq!(std::fs::read(&restored).unwrap(), before);
    assert_eq!(scln_files(w.dir.as_ref().unwrap()).len(), 2);
}

#[test]
fn new_captures_are_refused_while_failed_saves_hold_too_much_memory() {
    let job = capture_job();
    let c = Contents::new(job.doc, job.image).unwrap();
    let one = export_bytes(&export_of(&c, None, 1));
    let mut p = PendingSaves::with_limit(2 * one);
    for generation in 1..=3 {
        assert!(!p.is_full());
        assert!(p.refusal().is_none());
        p.track_failed(export_of(&c, None, generation));
    }
    // Over the limit: nothing is dropped, but new captures are refused with a reason.
    assert!(p.is_full());
    assert_eq!(p.failed_count(), 3);
    assert_eq!(p.unsaved_bytes(), 3 * one);
    let why = p.refusal().unwrap();
    assert!(
        why.contains("Capture refused") && why.contains("Retry"),
        "{why}"
    );
    // Once they are written, captures are taken again.
    for e in p.retry() {
        p.finished(&saved(&c, e.generation, e.seq));
    }
    assert!(!p.is_full() && p.is_empty());
    assert_eq!(PendingSaves::default().limit, MAX_UNSAVED_BYTES);
}

#[test]
fn a_save_queued_before_a_trash_follows_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let w = worker(dir.path());
    let opened = w.run(Job::Capture(capture_job())).opened.unwrap();
    let path = opened.path.clone().unwrap();
    let mut export = export_opened(&opened, 2);
    w.run(Job::Library(LibraryOp::Trash(path.clone())));
    export.doc.objects.push(Object::new(ObjectKind::Highlight {
        rect: Rect::new(0.0, 0.0, 2.0, 2.0),
    }));
    let saved = w.run(Job::Save(export)).saved.unwrap();
    assert!(!path.exists(), "not recreated at the old path");
    assert!(
        saved
            .path
            .starts_with(w.dir.as_ref().unwrap().join("Trash"))
    );
    assert_eq!(
        sc_format::read(&saved.path).unwrap().document.objects.len(),
        1
    );
    // Restored again: the next save goes back to the library folder.
    w.run(Job::Library(LibraryOp::Restore(saved.path.clone())));
    let again = w.run(Job::Save(export_opened(&opened, 2))).saved.unwrap();
    assert_eq!(again.path, path);
}

#[test]
fn a_file_deleted_outside_the_app_is_saved_as_a_new_capture() {
    let dir = tempfile::tempdir().unwrap();
    let w = worker(dir.path());
    let opened = w.run(Job::Capture(capture_job())).opened.unwrap();
    let path = opened.path.clone().unwrap();
    std::fs::remove_file(&path).unwrap();
    let mut export = export_opened(&opened, 2);
    export.name = "renamed".into();
    let done = w.run(Job::Save(export));
    assert!(
        done.message.contains("moved or deleted"),
        "{}",
        done.message
    );
    let saved = done.saved.unwrap();
    assert!(!path.exists());
    assert_eq!(saved.path.file_name().unwrap(), "renamed.scln");
}

#[test]
fn an_unreadable_file_is_not_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let w = worker(dir.path());
    let opened = w.run(Job::Capture(capture_job())).opened.unwrap();
    let path = opened.path.clone().unwrap();
    std::fs::write(&path, b"corrupt").unwrap();
    let done = w.run(Job::Save(export_opened(&opened, 2)));
    assert_eq!(done.failed_save, Some(2));
    assert_eq!(std::fs::read(&path).unwrap(), b"corrupt");
}

/// Rewrites entry `name` of the `.scln` at `path` with `edit`.
fn edit_entry(path: &Path, name: &str, edit: impl Fn(Vec<u8>) -> Vec<u8>) {
    edit_entry_as(path, name, zip::write::SimpleFileOptions::default(), edit);
}

/// [`edit_entry`], writing every entry with `options`.
fn edit_entry_as(
    path: &Path,
    name: &str,
    options: zip::write::SimpleFileOptions,
    edit: impl Fn(Vec<u8>) -> Vec<u8>,
) {
    use std::io::Read as _;
    let bytes = std::fs::read(path).unwrap();
    let mut src = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for i in 0..src.len() {
        let mut e = src.by_index(i).unwrap();
        let entry = e.name().unwrap().into_owned();
        let mut data = Vec::new();
        e.read_to_end(&mut data).unwrap();
        let data = if entry == name { edit(data) } else { data };
        out.start_file(entry, options).unwrap();
        out.write_all(&data).unwrap();
    }
    std::fs::write(path, out.finish().unwrap().into_inner()).unwrap();
}

#[test]
fn a_stale_save_never_overwrites_a_capture_that_took_its_files_name() {
    // Capture D, trash it, and capture E in the same second: E gets D's freed name. A save
    // of D sent after the trash (before the app learnt of the move) still names that path.
    let dir = tempfile::tempdir().unwrap();
    let w = worker(dir.path());
    let d = w.run(Job::Capture(capture_job())).opened.unwrap();
    let path = d.path.clone().unwrap();
    let trashed = w
        .run(Job::Library(LibraryOp::Trash(path.clone())))
        .moved
        .unwrap()
        .1;
    let d_before = std::fs::read(&trashed).unwrap();
    let e = w.run(Job::Capture(capture_job())).opened.unwrap();
    assert_eq!(e.path.as_ref(), Some(&path), "E took D's name");
    let e_before = std::fs::read(&path).unwrap();
    let mut stale = export_opened(&d, 2);
    stale.doc.objects.push(highlight(0.0));
    let done = w.run(Job::Save(stale.clone()));
    assert!(done.message.contains("another capture"), "{}", done.message);
    let saved = done.saved.unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), e_before, "E untouched");
    assert_eq!(std::fs::read(&trashed).unwrap(), d_before);
    assert!(saved.path != path && saved.path != trashed);
    let copy = sc_format::read(&saved.path).unwrap().document;
    assert_eq!(copy.objects, stale.doc.objects);
    let ids = [d.contents.document.id, e.contents.document.id];
    assert!(copy.id.is_some() && !ids.contains(&copy.id), "a fresh id");
    // Its later saves go to that copy, as that document.
    let again = w.run(Job::Save(Export { seq: 3, ..stale })).saved.unwrap();
    assert_eq!(again.path, saved.path);
    assert_eq!(std::fs::read(&path).unwrap(), e_before);
    assert_eq!(scln_files(w.dir.as_ref().unwrap()).len(), 2);
}

#[test]
fn untouched_captures_of_the_same_size_never_overwrite_each_other() {
    let dir = tempfile::tempdir().unwrap();
    let w = worker(dir.path());
    let a = w.run(Job::Capture(capture_job())).opened.unwrap();
    let b = w.run(Job::Capture(capture_job())).opened.unwrap();
    let b_path = b.path.clone().unwrap();
    let b_before = std::fs::read(&b_path).unwrap();
    // A save of A sent to B's path, even one claiming B's version: B holds another
    // document, so the save becomes a new capture.
    let mut e = export_opened(&a, 2);
    e.path = Some(b_path.clone());
    e.version.clone_from(&b.version);
    let saved = w.run(Job::Save(e)).saved.unwrap();
    assert_eq!(std::fs::read(&b_path).unwrap(), b_before);
    assert!(saved.path != b_path && Some(&saved.path) != a.path.as_ref());
    assert_eq!(scln_files(w.dir.as_ref().unwrap()).len(), 3);
}

#[test]
fn a_file_without_a_document_id_is_never_replaced() {
    // A file written before ids existed: even its own document (same version) does not
    // replace it, but saves as a new capture once, with an id, and saves go there after.
    let dir = tempfile::tempdir().unwrap();
    let w = worker(dir.path());
    let path = w
        .run(Job::Capture(capture_job()))
        .opened
        .unwrap()
        .path
        .unwrap();
    edit_entry(&path, sc_format::DOCUMENT, |d| {
        let mut doc = Document::from_json(std::str::from_utf8(&d).unwrap()).unwrap();
        doc.id = None;
        doc.to_json().unwrap().into_bytes()
    });
    let before = std::fs::read(&path).unwrap();
    let w = worker(dir.path());
    let (contents, version) = sc_format::read_versioned(&path).unwrap();
    assert!(contents.document.id.is_none());
    let opened = Opened {
        contents,
        path: Some(path.clone()),
        version: Some(version),
        name: "cap".into(),
        save_failed: false,
    };
    let mut e = export_opened(&opened, 2);
    e.doc.objects.push(highlight(0.0));
    let saved = w.run(Job::Save(e.clone())).saved.unwrap();
    assert_ne!(saved.path, path);
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert!(sc_format::read(&saved.path).unwrap().document.id.is_some());
    let again = w.run(Job::Save(Export { seq: 3, ..e })).saved.unwrap();
    assert_eq!(again.path, saved.path);
}

#[test]
fn files_created_for_documents_follow_moves_and_are_forgotten_when_reused() {
    let dir = tempfile::tempdir().unwrap();
    let w = worker(dir.path());
    let root = w.dir.clone().unwrap();
    let c = Contents::new(Document::new(Size::new(3, 3)), RgbaImage::new(3, 3)).unwrap();
    // A document with no file gets one; trashed, its later saves follow it there.
    let n = w.run(Job::Save(export_of(&c, None, 4))).saved.unwrap().path;
    let to = w
        .run(Job::Library(LibraryOp::Trash(n.clone())))
        .moved
        .unwrap()
        .1;
    let again = w.run(Job::Save(Export {
        seq: 5,
        ..export_of(&c, None, 4)
    }));
    assert_eq!(again.saved.unwrap().path, to, "{}", again.message);
    assert_eq!(scln_files(&root), Vec::<PathBuf>::new());
    // Restored, then deleted outside the app; another document's file takes the name.
    let back = w.run(Job::Library(LibraryOp::Restore(to))).moved.unwrap().1;
    assert_eq!(back, n);
    std::fs::remove_file(&n).unwrap();
    let other = Contents::new(Document::new(Size::new(3, 3)), RgbaImage::new(3, 3)).unwrap();
    let o = w
        .run(Job::Save(export_of(&other, None, 6)))
        .saved
        .unwrap()
        .path;
    assert_eq!(o, n, "the freed name is reused");
    let created = w.created.lock().unwrap();
    assert!(!created.contains_key(&4), "no longer that document's file");
    assert!(created.contains_key(&6));
    drop(created);
    let o_before = std::fs::read(&o).unwrap();
    let done = w.run(Job::Save(Export {
        seq: 7,
        ..export_of(&c, None, 4)
    }));
    let saved = done.saved.unwrap();
    assert_ne!(saved.path, o);
    assert_eq!(std::fs::read(&o).unwrap(), o_before);
}

#[test]
fn retried_saves_and_captures_in_flight_count_against_the_memory_cap() {
    let job = capture_job();
    let c = Contents::new(job.doc, job.image).unwrap();
    let one = export_bytes(&export_of(&c, None, 1));
    let mut p = PendingSaves::with_limit(2 * one + one / 2);
    p.track_failed(export_of(&c, None, 1));
    p.track_failed(export_of(&c, None, 2));
    assert!(!p.is_full());
    // Retry moves them to waiting: they still hold their memory until written.
    let again = p.retry();
    assert_eq!(p.failed_count(), 0);
    assert_eq!(p.unsaved_bytes(), 2 * one);
    // A capture on its way to its file takes it over the cap: the next one is refused.
    p.track_capture(9, one);
    assert!(p.is_full());
    let why = p.refusal().unwrap();
    assert!(why.contains("still being saved"), "{why}");
    // Once the capture reports back and a retried save is written, there is room again.
    p.finished(&Done {
        capture: Some(9),
        ..Done::default()
    });
    p.finished(&saved(&c, again[0].generation, again[0].seq));
    assert!(!p.is_full());
    p.finished(&saved(&c, again[1].generation, again[1].seq));
    assert!(p.is_empty());
}

/// A capture as a newer build left it: two objects of a type this build does not know,
/// using an asset this build sees as corrupt and one over its size limit. Returns it as
/// the editor would have it open, and those two assets' entry names.
fn capture_with_orphan_assets(w: &Worker) -> (Opened, [String; 2]) {
    let opened = w.run(Job::Capture(capture_job())).opened.unwrap();
    let path = opened.path.clone().unwrap();
    let corrupt = sc_format::sha256_hex(b"what the newer build meant");
    let big = vec![0_u8; 33 << 20];
    let big_hash = sc_format::sha256_hex(&big);
    edit_entry(&path, sc_format::DOCUMENT, |d| {
        let objects = format!(
            r#""objects": [{{"type": "sticker", "asset": "{corrupt}"}}, {{"type": "sticker", "asset": "{big_hash}"}}]"#
        );
        let json = String::from_utf8(d).unwrap();
        assert!(json.contains(r#""objects": []"#), "{json}");
        json.replace(r#""objects": []"#, &objects).into_bytes()
    });
    let names = [
        format!("assets/{corrupt}.png"),
        format!("assets/{big_hash}.png"),
    ];
    {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        let mut z = zip::ZipWriter::new_append(file).unwrap();
        let deflate = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        z.start_file(names[0].as_str(), deflate).unwrap();
        z.write_all(b"corrupt").unwrap();
        z.start_file(names[1].as_str(), deflate).unwrap();
        z.write_all(&big).unwrap();
        z.finish().unwrap();
    }
    let (contents, version) = sc_format::read_versioned(&path).unwrap();
    assert_eq!(contents.document.unknown_objects.len(), 2);
    let reopened = Opened {
        contents,
        path: Some(path),
        version: Some(version),
        name: "cap".into(),
        save_failed: false,
    };
    (reopened, names)
}

/// The raw (still compressed) bytes and CRC of entries `names` of the archive at `path`.
fn raw_entries(path: &Path, names: &[String]) -> Vec<(u32, Vec<u8>)> {
    use std::io::Read as _;
    let mut a = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    names
        .iter()
        .map(|n| {
            let mut e = a.get_raw_by_raw_name(n.as_bytes()).unwrap();
            let mut out = Vec::new();
            e.read_to_end(&mut out).unwrap();
            (e.crc32(), out)
        })
        .collect()
}

#[test]
fn saves_keep_assets_of_unknown_objects_this_build_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let w = worker(dir.path());
    let (reopened, names) = capture_with_orphan_assets(&w);
    let path = reopened.path.clone().unwrap();
    let before = raw_entries(&path, &names);
    let mut e = export_opened(&reopened, 2);
    e.doc.objects.push(highlight(0.0));
    let saved = w.run(Job::Save(e)).saved.unwrap();
    assert_eq!(saved.path, path);
    assert_eq!(
        raw_entries(&path, &names),
        before,
        "carried over byte for byte"
    );
}

#[test]
fn a_save_declined_because_the_file_changed_keeps_its_carried_assets() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = worker(dir.path());
    let (reopened, names) = capture_with_orphan_assets(&w);
    let path = reopened.path.clone().unwrap();
    let before = raw_entries(&path, &names);
    let mut e = export_opened(&reopened, 2);
    e.doc.objects.push(highlight(0.0));
    w.before_replace = Some(|p: &Path| {
        std::fs::write(p, b"written elsewhere").unwrap();
    });
    let done = w.run(Job::Save(e));
    assert!(
        done.message.contains("changed elsewhere"),
        "{}",
        done.message
    );
    let saved = done.saved.unwrap();
    assert_ne!(saved.path, path, "saved as a new capture");
    assert_eq!(
        raw_entries(&saved.path, &names),
        before,
        "the new capture carries the assets byte for byte"
    );
}

#[test]
fn finishing_runs_every_queued_job_first() {
    let dir = tempfile::tempdir().unwrap();
    let w = worker(dir.path());
    let root = w.dir.clone().unwrap();
    let (tx, rx) = channel();
    let mut saver = spawn_saver(w, move |d| {
        let _ = tx.send(d);
    });
    for _ in 0..5 {
        assert!(saver.send(Job::Capture(capture_job())));
    }
    assert!(saver.finish(Duration::from_secs(60)));
    assert_eq!(rx.try_iter().filter(|d| d.opened.is_some()).count(), 5);
    let files = std::fs::read_dir(&root)
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .path()
                .extension()
                .is_some_and(|x| x == "scln")
        })
        .count();
    assert_eq!(files, 5, "every capture in flight was written");
    assert!(
        !saver.send(Job::Capture(capture_job())),
        "the worker has stopped"
    );
    assert!(saver.finish(Duration::from_secs(1)));
}
