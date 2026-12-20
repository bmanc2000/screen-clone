use std::path::Path;

use super::*;

fn parse(args: &[&str]) -> Result<Args> {
    Args::parse(args.iter().map(|s| (*s).to_owned()))
}

#[test]
fn parses_arguments() {
    assert_eq!(parse(&[]).unwrap(), Args::default());
    let a = parse(&["--capture", "--open", "x.png"]).unwrap();
    assert!(a.capture);
    assert_eq!(a.open, Some(PathBuf::from("x.png")));
    assert!(parse(&["--open"]).is_err());
    assert!(parse(&["--bogus"]).is_err());
}

#[test]
fn open_paths_are_made_absolute() {
    let rel = Path::new("no-such-capture.scln");
    let err = format!("{:#}", open_file(rel).unwrap_err());
    let abs = std::env::current_dir().unwrap().join(rel);
    assert!(err.contains(&abs.display().to_string()), "{err}");
}

/// A worker on temp folders (never the real library). `dir` may be a file, so every save
/// into the library fails.
fn worker(root: &Path, db: &Path) -> output::Worker {
    let lib = sc_library::Library::open(&db.join("lib"), &db.join("library.db")).unwrap();
    output::Worker::new(
        FontBook::bundled(),
        false,
        Some(root.to_path_buf()),
        Some(Arc::new(lib)),
    )
}

fn capture() -> output::Job {
    let image = image::RgbaImage::from_pixel(5, 4, image::Rgba([1, 2, 3, 255]));
    output::Job::Capture(output::CaptureJob {
        id: 1,
        doc: sc_core::Document::new(sc_core::Size::new(5, 4)),
        image,
        stem: "cap".into(),
    })
}

#[test]
fn retrying_a_failed_capture_after_newer_edits_were_saved_keeps_the_edits() {
    let tmp = tempfile::tempdir().unwrap();
    let blocked = tmp.path().join("not-a-folder");
    std::fs::write(&blocked, b"").unwrap();
    let ctx = egui::Context::default();
    let mut editor = Editor::new(FontBook::bundled());
    let mut pending = output::PendingSaves::default();
    // S1: the pristine capture, not written, kept for retry.
    let opened = worker(&blocked, &tmp.path().join("db1"))
        .run(capture())
        .opened
        .unwrap();
    assert!(switch_document(&mut editor, &mut pending, &ctx, opened).is_none());
    assert_eq!(pending.failed_count(), 1);
    // The folder works again; S3, the edited capture, is saved and creates file B.
    let ok_root = tmp.path().join("lib");
    std::fs::create_dir_all(&ok_root).unwrap();
    let working = worker(&ok_root, &tmp.path().join("db2"));
    let mut s3 = editor.export().unwrap();
    s3.doc
        .objects
        .push(sc_core::Object::new(sc_core::ObjectKind::Highlight {
            rect: sc_core::Rect::new(0.0, 0.0, 2.0, 2.0),
        }));
    let done3 = working.run(output::Job::Save(s3.clone()));
    let b = done3.saved.as_ref().unwrap().path.clone();
    // Retry is pressed before S3's result reaches the app: S1 runs after S3.
    let again = pending.retry();
    assert_eq!(again.len(), 1);
    let done1 = working.run(output::Job::Save(again.into_iter().next().unwrap()));
    assert!(done1.saved.is_none(), "{}", done1.message);
    assert_eq!(
        sc_format::read(&b).unwrap().document.objects,
        s3.doc.objects,
        "B keeps S3's edits"
    );
    assert!(!pending.finished(&done3));
    assert!(!pending.finished(&done1));
    assert!(pending.is_empty(), "nothing left to retry");
    let files = std::fs::read_dir(&ok_root)
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .path()
                .extension()
                .is_some_and(|x| x == "scln")
        })
        .count();
    assert_eq!(files, 1);
}

#[test]
fn a_capture_that_failed_to_save_is_retried_not_lost() {
    let tmp = tempfile::tempdir().unwrap();
    let blocked = tmp.path().join("not-a-folder");
    std::fs::write(&blocked, b"").unwrap();
    let ctx = egui::Context::default();
    let mut editor = Editor::new(FontBook::bundled());
    let mut pending = output::PendingSaves::default();
    let failing = worker(&blocked, &tmp.path().join("db1"));
    let done = failing.run(capture());
    let opened = done.opened.unwrap();
    assert!(
        opened.save_failed && opened.path.is_none(),
        "{}",
        done.message
    );
    assert!(switch_document(&mut editor, &mut pending, &ctx, opened).is_none());
    assert_eq!(pending.failed_count(), 1, "kept for retry");
    // Another capture opens; the unsaved one has no edits but is still not dropped.
    let ok_root = tmp.path().join("lib");
    std::fs::create_dir_all(&ok_root).unwrap();
    let working = worker(&ok_root, &tmp.path().join("db2"));
    let other = working.run(capture()).opened.unwrap();
    assert!(!other.save_failed);
    assert!(switch_document(&mut editor, &mut pending, &ctx, other).is_none());
    assert_eq!(pending.failed_count(), 1);
    // Retry (or quitting, which retries every failed save) writes it.
    let again = pending.retry();
    assert_eq!(again.len(), 1);
    for e in again {
        let done = working.run(output::Job::Save(e));
        assert!(!pending.finished(&done));
        assert!(done.saved.unwrap().path.exists());
    }
    assert_eq!(pending.failed_count(), 0);
    let files = std::fs::read_dir(&ok_root)
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .path()
                .extension()
                .is_some_and(|x| x == "scln")
        })
        .count();
    assert_eq!(files, 2, "both captures are on disk");
}
