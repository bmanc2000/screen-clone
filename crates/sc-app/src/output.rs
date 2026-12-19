//! Where images and documents go: `.scln` files in the library, the clipboard, and files
//! chosen in Save as. Everything here runs on one worker thread, off the UI thread, in order,
//! so jobs never race for the clipboard or a file.

use std::borrow::Cow;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Sender, channel};

use anyhow::{Context as _, Result};
use sc_capture::RgbaImage;
use sc_core::Document;
use sc_format::Contents;
use sc_library::Library;
use sc_render::{ExportFormat, FontBook};

use crate::editor::Export;

/// The library folder, `Documents\Screen Clone`, created if missing.
pub fn library_dir() -> Result<PathBuf> {
    let docs = directories::UserDirs::new()
        .and_then(|d| d.document_dir().map(Path::to_path_buf))
        .context("finding the Documents folder")?;
    let dir = docs.join("Screen Clone");
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    Ok(dir)
}

/// The library index, `%LOCALAPPDATA%\ScreenClone\library.db`.
pub fn library_db() -> Result<PathBuf> {
    let base = directories::BaseDirs::new().context("finding the local app data folder")?;
    Ok(base.data_local_dir().join("ScreenClone").join("library.db"))
}

/// `YYYY-MM-DD_HH-MM-SS`, the file stem for a capture taken at local time `t`.
pub fn file_stem(t: &jiff::civil::DateTime) -> String {
    t.strftime("%Y-%m-%d_%H-%M-%S").to_string()
}

/// The local wall-clock time of `t`, falling back to UTC if the time zone cannot be read.
pub fn local_time(t: std::time::SystemTime) -> jiff::civil::DateTime {
    let ts = jiff::Timestamp::try_from(t).unwrap_or_else(|_| jiff::Timestamp::now());
    let tz = jiff::tz::TimeZone::try_system().unwrap_or(jiff::tz::TimeZone::UTC);
    tz.to_datetime(ts)
}

/// A fresh capture to copy and keep.
#[derive(Debug)]
pub struct CaptureJob {
    pub image: RgbaImage,
    /// An empty document for the image, with its metadata filled in.
    pub doc: Document,
    /// File stem for the new `.scln`.
    pub stem: String,
}

/// Library changes made from the library window.
#[derive(Debug, Clone, PartialEq)]
pub enum LibraryOp {
    AddTag(PathBuf, String),
    RemoveTag(PathBuf, String),
    Favorite(PathBuf, bool),
    Trash(PathBuf),
    Restore(PathBuf),
}

/// Work for the output thread.
#[derive(Debug)]
pub enum Job {
    /// A fresh capture: copied to the clipboard and saved as a new `.scln` in the library,
    /// then opened.
    Capture(CaptureJob),
    /// The edited document back into its `.scln` (or a new one in the library).
    Save(Export),
    /// Read a `.scln` to open it in the editor.
    Load(PathBuf),
    /// The edited image, flattened, to the clipboard.
    Copy(Export),
    /// The edited image, flattened, to a file the user chose.
    SaveAs {
        export: Export,
        path: PathBuf,
    },
    /// The edited image as `<name>_edited.png` in the library folder.
    QuickExport(Export),
    /// A library capture's current render to the clipboard.
    CopyFile(PathBuf),
    /// A library capture's current render to an image file the user chose.
    ExportFile {
        src: PathBuf,
        dest: PathBuf,
    },
    Library(LibraryOp),
}

/// A document to open in the editor.
#[derive(Debug)]
pub struct Opened {
    pub contents: Contents,
    /// Its file, or `None` if it could not be saved.
    pub path: Option<PathBuf>,
    /// The name to show and to save under: the file stem.
    pub name: String,
}

/// A document written by [`Job::Save`].
#[derive(Debug)]
pub struct Saved {
    /// The editor generation of the document; see [`Export::generation`].
    pub generation: u64,
    /// The document as sent, so the editor can tell later edits from saved ones.
    pub doc: Document,
    pub path: PathBuf,
}

/// What a finished job reports back.
#[derive(Debug, Default)]
pub struct Done {
    /// One line for the status toast.
    pub message: String,
    pub saved: Option<Saved>,
    /// For a failed save: the generation of the document that was not written.
    pub failed_save: Option<u64>,
    pub opened: Option<Opened>,
    /// A capture moved to or from the trash: `(from, to)`.
    pub moved: Option<(PathBuf, PathBuf)>,
}

impl Done {
    fn message(message: String) -> Self {
        Self {
            message,
            ..Self::default()
        }
    }
}

/// Saves of documents that are no longer open (replaced by another capture). Each is kept in
/// memory until it is written, so a failed write never silently loses the edits; failed ones
/// can be retried.
#[derive(Debug, Default)]
pub struct PendingSaves {
    waiting: Vec<Export>,
    failed: Vec<Export>,
}

impl PendingSaves {
    /// Remembers `export` until a [`Done`] reports on it.
    pub fn track(&mut self, export: Export) {
        self.waiting.push(export);
    }

    /// Updates from a finished job. Returns true when a tracked save just failed.
    pub fn finished(&mut self, done: &Done) -> bool {
        if let Some(s) = &done.saved {
            self.waiting.retain(|e| e.generation != s.generation);
            self.failed.retain(|e| e.generation != s.generation);
        }
        let Some(g) = done.failed_save else {
            return false;
        };
        let (failed, rest): (Vec<_>, Vec<_>) =
            self.waiting.drain(..).partition(|e| e.generation == g);
        self.waiting = rest;
        let any = !failed.is_empty();
        self.failed.extend(failed);
        any
    }

    pub fn failed_count(&self) -> usize {
        self.failed.len()
    }

    /// True while any tracked save has not been written.
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.waiting.is_empty() && self.failed.is_empty()
    }

    /// Every save not yet known to be written, waiting or failed.
    pub fn all(&self) -> impl Iterator<Item = &Export> {
        self.waiting.iter().chain(&self.failed)
    }

    /// The failed saves, to send again; they are tracked as waiting once more.
    pub fn retry(&mut self) -> Vec<Export> {
        let again = std::mem::take(&mut self.failed);
        self.waiting.extend(again.iter().cloned());
        again
    }

    /// A tracked document's path moved (to or from the trash).
    pub fn retarget(&mut self, from: &Path, to: &Path) {
        for e in self.waiting.iter_mut().chain(&mut self.failed) {
            if e.path.as_deref() == Some(from) {
                e.path = Some(to.to_path_buf());
            }
        }
    }
}

/// What the worker needs besides the job.
#[derive(Debug, Clone)]
pub struct Worker {
    pub fonts: FontBook,
    /// Whether captures and copies go to the clipboard (off in tests).
    pub clipboard: bool,
    /// The library folder, if it could be created.
    pub dir: Option<PathBuf>,
    /// The library index, if it could be opened.
    pub library: Option<Arc<Library>>,
}

/// Runs every job on one worker thread, in order. `on_done` receives the result of each.
pub fn spawn_saver(worker: Worker, on_done: impl Fn(Done) + Send + 'static) -> Sender<Job> {
    let (tx, rx) = channel::<Job>();
    std::thread::Builder::new()
        .name("capture-saver".into())
        .spawn(move || {
            for job in rx {
                on_done(worker.run(job));
            }
        })
        .expect("spawning the capture saver thread");
    tx
}

fn failed(what: &str, e: &anyhow::Error) -> String {
    tracing::error!(error = format!("{e:#}"), "{what} failed");
    format!("Failed {what}: {e:#}")
}

fn flatten(export: &Export, fonts: &FontBook) -> Result<RgbaImage> {
    sc_render::flatten(&export.doc, &export.image, fonts).context("rendering the image")
}

impl Worker {
    pub fn run(&self, job: Job) -> Done {
        match job {
            Job::Capture(job) => self.capture(job),
            Job::Save(export) => {
                let generation = export.generation;
                match self.save_document(&export) {
                    Ok(path) => {
                        tracing::info!(path = %path.display(), "document saved");
                        Done {
                            message: format!("Saved {}", path.display()),
                            saved: Some(Saved {
                                generation,
                                doc: export.doc,
                                path,
                            }),
                            ..Done::default()
                        }
                    }
                    Err(e) => Done {
                        failed_save: Some(generation),
                        ..Done::message(failed("saving", &e))
                    },
                }
            }
            Job::Load(path) => match sc_format::read(&path) {
                Ok(contents) => Done {
                    opened: Some(Opened {
                        contents,
                        name: stem_of(&path),
                        path: Some(path),
                    }),
                    ..Done::default()
                },
                Err(e) => Done::message(failed(
                    "opening",
                    &anyhow::Error::new(e).context(path.display().to_string()),
                )),
            },
            Job::Copy(export) => Done::message(
                match flatten(&export, &self.fonts).and_then(|img| self.copy(&img)) {
                    Ok(()) => "Copied to the clipboard".to_owned(),
                    Err(e) => failed("copying", &e),
                },
            ),
            Job::SaveAs { export, path } => Done::message(
                match flatten(&export, &self.fonts).and_then(|img| save_as(&img, &path)) {
                    Ok(()) => {
                        tracing::info!(path = %path.display(), "image saved");
                        format!("Saved {}", path.display())
                    }
                    Err(e) => failed("saving", &e),
                },
            ),
            Job::QuickExport(export) => Done::message(
                match flatten(&export, &self.fonts).and_then(|img| self.quick_export(&img, &export))
                {
                    Ok(p) => {
                        tracing::info!(path = %p.display(), "image exported");
                        format!("Exported {}", p.display())
                    }
                    Err(e) => failed("exporting", &e),
                },
            ),
            Job::CopyFile(path) => Done::message(
                match read_flattened(&path).and_then(|img| self.copy(&img)) {
                    Ok(()) => "Copied to the clipboard".to_owned(),
                    Err(e) => failed("copying", &e),
                },
            ),
            Job::ExportFile { src, dest } => Done::message(
                match read_flattened(&src).and_then(|img| save_as(&img, &dest)) {
                    Ok(()) => format!("Saved {}", dest.display()),
                    Err(e) => failed("exporting", &e),
                },
            ),
            Job::Library(op) => self.library_op(&op),
        }
    }

    fn copy(&self, img: &RgbaImage) -> Result<()> {
        if self.clipboard {
            copy_to_clipboard(img)
        } else {
            Ok(())
        }
    }

    fn library(&self) -> Result<&Library> {
        self.library
            .as_deref()
            .context("the library index is unavailable")
    }

    fn dir(&self) -> Result<&Path> {
        self.dir
            .as_deref()
            .context("the library folder is unavailable")
    }

    /// Re-indexes `path` now rather than waiting for the watcher, so views update at once.
    fn reindex(&self, path: &Path) {
        if let Some(lib) = &self.library
            && let Err(e) = lib.refresh_path(path)
        {
            tracing::warn!(path = %path.display(), error = %e, "indexing failed");
        }
    }

    /// Copies the capture, then writes it as a new `.scln` in the library and opens it. If it
    /// cannot be written it still opens, unsaved, so nothing is lost.
    fn capture(&self, job: CaptureJob) -> Done {
        let CaptureJob { image, doc, stem } = job;
        let (w, h) = image.dimensions();
        let mut notes = Vec::new();
        match self.copy(&image) {
            Ok(()) => notes.push("copied".to_owned()),
            Err(e) => tracing::error!(error = format!("{e:#}"), "clipboard failed"),
        }
        let contents = match Contents::new(doc, image) {
            Ok(c) => c,
            Err(e) => return Done::message(failed("saving the capture", &anyhow::Error::new(e))),
        };
        let saved = self.dir().and_then(|d| {
            sc_format::save_new(d, &stem, &contents, &contents.base).context("saving the capture")
        });
        let path = match saved {
            Ok(p) => {
                tracing::info!(path = %p.display(), "capture saved");
                self.reindex(&p);
                notes.push(format!("saved {}", p.display()));
                Some(p)
            }
            Err(e) => {
                notes.push(failed("saving", &e));
                None
            }
        };
        Done {
            message: format!("{w}×{h} capture: {}", notes.join(", ")),
            opened: Some(Opened {
                contents,
                name: path.as_deref().map_or(stem, stem_of),
                path,
            }),
            ..Done::default()
        }
    }

    /// Writes the edited document into its file (or a new one), keeping the tags and
    /// favourite the library set on the file meanwhile.
    fn save_document(&self, export: &Export) -> Result<PathBuf> {
        let flat = flatten(export, &self.fonts)?;
        let mut contents = Contents {
            document: export.doc.clone(),
            base: Arc::clone(&export.image),
            base_png: Arc::clone(&export.base_png),
            assets: export.assets.clone(),
        };
        let path = match &export.path {
            Some(path) => {
                if let Ok(s) = sc_format::read_summary(path) {
                    let m = &mut contents.document.metadata;
                    m.tags = s.document.metadata.tags;
                    m.favorite = s.document.metadata.favorite;
                }
                sc_format::save(path, &contents, &flat)
                    .with_context(|| format!("saving {}", path.display()))?;
                path.clone()
            }
            None => sc_format::save_new(self.dir()?, &export.name, &contents, &flat)
                .context("saving to the library")?,
        };
        self.reindex(&path);
        Ok(path)
    }

    fn quick_export(&self, img: &RgbaImage, export: &Export) -> Result<PathBuf> {
        let bytes = sc_render::encode(img, ExportFormat::Png).context("encoding the image")?;
        let stem = format!("{}_edited", export.name);
        Ok(sc_format::atomic::write_new(
            self.dir()?,
            &stem,
            "png",
            |w| w.write_all(&bytes),
        )?)
    }

    fn library_op(&self, op: &LibraryOp) -> Done {
        let lib = match self.library() {
            Ok(l) => l,
            Err(e) => return Done::message(failed("updating the library", &e)),
        };
        let result = match op {
            LibraryOp::AddTag(p, t) => lib.add_tag(p, t).map(|_| None),
            LibraryOp::RemoveTag(p, t) => lib.remove_tag(p, t).map(|_| None),
            LibraryOp::Favorite(p, f) => lib.set_favorite(p, *f).map(|_| None),
            LibraryOp::Trash(p) => lib.move_to_trash(p).map(|to| Some((p.clone(), to))),
            LibraryOp::Restore(p) => lib.restore(p).map(|to| Some((p.clone(), to))),
        };
        match result {
            Ok(moved) => Done {
                message: match op {
                    LibraryOp::Trash(_) => "Moved to the trash".to_owned(),
                    LibraryOp::Restore(_) => "Restored from the trash".to_owned(),
                    _ => String::new(),
                },
                moved,
                ..Done::default()
            },
            Err(e) => Done::message(failed("updating the library", &e.into())),
        }
    }
}

/// The file stem of `path`, as a display name.
pub fn stem_of(path: &Path) -> String {
    path.file_stem().map_or_else(
        || "capture".to_owned(),
        |s| s.to_string_lossy().into_owned(),
    )
}

fn read_flattened(path: &Path) -> Result<RgbaImage> {
    sc_format::read_flattened(path).with_context(|| format!("reading {}", path.display()))
}

/// Encodes `img` in the format of `path`'s extension and writes it there, atomically: a failed
/// save never leaves a half-written file (or destroys the old one).
pub fn save_as(img: &RgbaImage, path: &Path) -> Result<()> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default();
    let format = ExportFormat::from_extension(ext)
        .with_context(|| format!("unsupported file type {ext:?}; use PNG, JPEG, WebP or BMP"))?;
    let bytes = sc_render::encode(img, format).context("encoding the image")?;
    sc_format::atomic::write_replace(path, |w| w.write_all(&bytes))
        .with_context(|| format!("saving {}", path.display()))
}

/// `img` composited onto black, so gaps between monitors (transparent in the PNG) do not paste
/// as garbage in apps that ignore clipboard alpha. Borrowed when the image is already opaque.
pub fn opaque_for_clipboard(img: &RgbaImage) -> Cow<'_, RgbaImage> {
    if img.pixels().all(|p| p.0[3] == 255) {
        return Cow::Borrowed(img);
    }
    let mut out = img.clone();
    for p in out.pixels_mut() {
        let a = u16::from(p.0[3]);
        for c in &mut p.0[..3] {
            // a <= 255, so the product fits and the quotient is at most 255.
            *c = u8::try_from(u16::from(*c) * a / 255).unwrap_or(u8::MAX);
        }
        p.0[3] = 255;
    }
    Cow::Owned(out)
}

/// Puts `img` on the clipboard as an opaque bitmap.
pub fn copy_to_clipboard(img: &RgbaImage) -> Result<()> {
    let img = opaque_for_clipboard(img);
    let mut cb = arboard::Clipboard::new().context("opening the clipboard")?;
    cb.set_image(arboard::ImageData {
        width: img.width() as usize,
        height: img.height() as usize,
        bytes: Cow::Borrowed(img.as_raw()),
    })
    .context("copying the image to the clipboard")
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::GenericImageView as _;
    use sc_core::{Object, ObjectKind, Rect, Size};

    fn t() -> jiff::civil::DateTime {
        jiff::civil::date(2026, 3, 7).at(9, 5, 2, 0)
    }

    /// A worker on a temp library folder and index (never the real ones).
    fn worker(dir: &Path) -> Worker {
        let root = dir.join("lib");
        let lib = Library::open(&root, &dir.join("db/library.db")).unwrap();
        Worker {
            fonts: FontBook::bundled(),
            clipboard: false,
            dir: Some(root),
            library: Some(Arc::new(lib)),
        }
    }

    fn export_of(contents: &Contents, path: Option<PathBuf>, generation: u64) -> Export {
        Export {
            doc: contents.document.clone(),
            image: Arc::clone(&contents.base),
            base_png: Arc::clone(&contents.base_png),
            assets: contents.assets.clone(),
            path,
            name: "cap".into(),
            generation,
        }
    }

    fn capture_job() -> CaptureJob {
        let mut doc = Document::new(Size::new(6, 4));
        doc.metadata.app_name = "Notepad".into();
        CaptureJob {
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
        let w = Worker {
            fonts: FontBook::bundled(),
            clipboard: false,
            dir: None,
            library: None,
        };
        let done = w.run(Job::Capture(capture_job()));
        let opened = done.opened.unwrap();
        assert!(opened.path.is_none());
        assert!(done.message.contains("Failed saving"), "{}", done.message);
    }

    #[test]
    fn saves_write_back_into_the_same_file_and_keep_library_tags() {
        let dir = tempfile::tempdir().unwrap();
        let w = worker(dir.path());
        let opened = w.run(Job::Capture(capture_job())).opened.unwrap();
        let path = opened.path.unwrap();
        let lib = w.library.as_ref().unwrap();
        // The library tags the file while the editor has it open.
        lib.add_tag(&path, "bug").unwrap();
        let mut export = export_of(&opened.contents, Some(path.clone()), 3);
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
            p.finished(&Done {
                saved: Some(Saved {
                    generation: g,
                    doc: c.document.clone(),
                    path: PathBuf::new(),
                }),
                ..Done::default()
            });
        }
        assert!(p.is_empty());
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
}
