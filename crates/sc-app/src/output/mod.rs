//! Where images and documents go: `.scln` files in the library, the clipboard, and files
//! chosen in Save as. Everything here runs on one worker thread, off the UI thread, in order,
//! so jobs never race for the clipboard or a file.

use std::borrow::Cow;
use std::collections::HashMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use anyhow::{Context as _, Result};
use sc_capture::RgbaImage;
use sc_core::{Document, DocumentId};
use sc_format::Contents;
use sc_library::Library;
use sc_render::{ExportFormat, FontBook};

use crate::editor::Export;

mod pending;
mod saver;

pub use pending::PendingSaves;
pub use saver::{Saver, spawn_saver};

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
    /// Tells this capture's [`Done`] apart; see [`PendingSaves::track_capture`].
    pub id: u64,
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
    /// Ends the worker after every job queued before it; see [`Saver::finish`].
    Shutdown,
}

/// A document to open in the editor.
#[derive(Debug)]
pub struct Opened {
    pub contents: Contents,
    /// Its file, or `None` if it could not be saved.
    pub path: Option<PathBuf>,
    /// The version of the annotations in `path`; see [`sc_format::document_version`].
    pub version: Option<String>,
    /// The name to show and to save under: the file stem.
    pub name: String,
    /// A fresh capture whose `.scln` could not be written: it exists only in memory until a
    /// save succeeds, so the app keeps it for retry.
    pub save_failed: bool,
}

/// A document written by [`Job::Save`].
#[derive(Debug)]
pub struct Saved {
    /// The editor generation of the document; see [`Export::generation`].
    pub generation: u64,
    /// The document as sent, so the editor can tell later edits from saved ones, with the id
    /// it was written under: a save as a new capture gives it a fresh one, which the editor
    /// takes on.
    pub doc: Document,
    pub path: PathBuf,
    /// The version of the annotations now in `path`.
    pub version: String,
    /// See [`Export::seq`].
    pub seq: u64,
}

/// What a save does with the file it targets; see [`Worker::save_document`].
#[derive(Debug, Clone, Copy)]
enum Decision {
    /// Replace it: it holds this document, as this save last knew it.
    Replace,
    /// Save as a new capture instead, because the file (the message says why).
    New(&'static str),
    /// Write nothing: the file holds a newer save of the same document.
    Skip,
}

/// What a finished job reports back.
#[derive(Debug, Default)]
pub struct Done {
    /// One line for the status toast.
    pub message: String,
    pub saved: Option<Saved>,
    /// For a failed save: the [`Export::seq`] of the export that was not written.
    pub failed_save: Option<u64>,
    /// For a save that was not written because a newer save of the same document already
    /// was: its [`Export::seq`]. Nothing is lost, so it is neither saved nor failed.
    pub superseded_save: Option<u64>,
    pub opened: Option<Opened>,
    /// A capture moved to or from the trash: `(from, to)`.
    pub moved: Option<(PathBuf, PathBuf)>,
    /// For a [`Job::Capture`], whatever became of it: its [`CaptureJob::id`].
    pub capture: Option<u64>,
}

impl Done {
    fn message(message: String) -> Self {
        Self {
            message,
            ..Self::default()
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
    /// Files this worker moved (to or from the trash): old path → new path, so a save queued
    /// before the move still finds its file. An entry is dropped once this worker puts
    /// another file at its old path, and is not followed while a file exists there: that is a
    /// different file, whose saves must stay its own.
    ///
    /// This path bookkeeping (with `created`) is best-effort: what guarantees a save never
    /// overwrites another capture is the document id check in [`Worker::save_document`]. A
    /// mistake here can only make a duplicate capture.
    pub moves: Arc<Mutex<HashMap<PathBuf, PathBuf>>>,
    /// Files this worker created for a document (by editor generation): for one that had no
    /// file, whose file had gone, or whose file had changed under it, with the fresh id the
    /// document was given there. Later saves of the same document go there (as that id)
    /// instead of making another new file. Followed through moves this worker makes, and
    /// dropped once it puts another file at that path.
    pub created: Arc<Mutex<HashMap<u64, (PathBuf, DocumentId)>>>,
    /// The [`Export::seq`] and annotations version this worker last wrote for each document
    /// (by generation), so a save queued before the previous one reported back is not mistaken
    /// for a stale one, and an older save that arrives after a newer one is skipped.
    pub written: Arc<Mutex<HashMap<u64, (u64, String)>>>,
    /// Runs just before a save re-checks its file and replaces it, to change the file there.
    #[cfg(test)]
    pub before_replace: Option<fn(&Path)>,
}

impl Worker {
    pub fn new(
        fonts: FontBook,
        clipboard: bool,
        dir: Option<PathBuf>,
        library: Option<Arc<Library>>,
    ) -> Self {
        Self {
            fonts,
            clipboard,
            dir,
            library,
            moves: Arc::default(),
            created: Arc::default(),
            written: Arc::default(),
            #[cfg(test)]
            before_replace: None,
        }
    }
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
            Job::Shutdown => Done::default(),
            Job::Save(export) => match self.save_document(&export) {
                Ok(None) => {
                    tracing::info!(name = %export.name, seq = export.seq, "skipped a save older than one already written");
                    Done {
                        superseded_save: Some(export.seq),
                        ..Done::message(format!(
                            "Skipped an older save of {}: newer edits are already saved",
                            export.name
                        ))
                    }
                }
                Ok(Some((path, version, note, id))) => {
                    tracing::info!(path = %path.display(), "document saved");
                    let mut doc = export.doc;
                    doc.id = id;
                    Done {
                        message: note.unwrap_or_else(|| format!("Saved {}", path.display())),
                        saved: Some(Saved {
                            generation: export.generation,
                            doc,
                            path,
                            version,
                            seq: export.seq,
                        }),
                        ..Done::default()
                    }
                }
                Err(e) => Done {
                    failed_save: Some(export.seq),
                    ..Done::message(failed("saving", &e))
                },
            },
            Job::Load(path) => match sc_format::read_versioned(&path) {
                Ok((contents, version)) => Done {
                    opened: Some(Opened {
                        contents,
                        name: stem_of(&path),
                        path: Some(path),
                        version: Some(version),
                        save_failed: false,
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
                match self.read_flattened(&path).and_then(|img| self.copy(&img)) {
                    Ok(()) => "Copied to the clipboard".to_owned(),
                    Err(e) => failed("copying", &e),
                },
            ),
            Job::ExportFile { src, dest } => Done::message(
                match self
                    .read_flattened(&src)
                    .and_then(|img| save_as(&img, &dest))
                {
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
        let id = job.id;
        Done {
            capture: Some(id),
            ..self.capture_inner(job)
        }
    }

    fn capture_inner(&self, job: CaptureJob) -> Done {
        let CaptureJob {
            image, doc, stem, ..
        } = job;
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
                self.path_reused(&p);
                self.reindex(&p);
                notes.push(format!("saved {}", p.display()));
                Some(p)
            }
            Err(e) => {
                notes.push(failed("saving", &e));
                None
            }
        };
        let version = path
            .as_ref()
            .and_then(|_| sc_format::document_version(&contents.document).ok());
        Done {
            message: format!("{w}×{h} capture: {}", notes.join(", ")),
            opened: Some(Opened {
                contents,
                name: path.as_deref().map_or(stem, stem_of),
                save_failed: path.is_none(),
                path,
                version,
            }),
            ..Done::default()
        }
    }

    /// Where a file this worker moved is now (following several moves), or `path` itself. A
    /// move is not followed while a file exists at its old path: that is another file.
    fn resolve(&self, path: &Path) -> PathBuf {
        let moves = self.moves.lock().unwrap_or_else(PoisonError::into_inner);
        let mut p = path.to_path_buf();
        for _ in 0..16 {
            if p.exists() {
                break;
            }
            match moves
                .iter()
                .find(|(from, _)| sc_library::same_path(from, &p))
            {
                Some((_, to)) => p = to.clone(),
                None => break,
            }
        }
        p
    }

    /// A file now exists at `path` that this worker put there: moves from `path`, and files
    /// created for documents at `path`, no longer describe the file at it.
    fn path_reused(&self, path: &Path) {
        self.moves
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|from, _| !sc_library::same_path(from, path));
        self.created
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|_, (p, _)| !sc_library::same_path(p, path));
    }

    /// Opens the existing file (its tags, favourite, document id and annotations version),
    /// retrying briefly in case another program holds it. Also returns the file's
    /// [`file_stamp`] from just before it was read, so a change made after that is noticed.
    fn current_file(path: &Path) -> Result<(sc_format::Existing, Option<FileStamp>)> {
        let mut last = None;
        for attempt in 0..3 {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(100));
            }
            let stamp = file_stamp(path);
            match sc_format::open_existing(path) {
                Ok(s) => return Ok((s, stamp)),
                Err(e) => last = Some(e),
            }
        }
        Err(anyhow::Error::new(last.expect("at least one attempt"))
            .context(format!("reading {} before saving over it", path.display())))
    }

    /// Where saves of `export` go, and the id the document has there: the file this worker
    /// created for the document (with the id it was given), or its own file (with its own id),
    /// either followed through moves this worker made.
    fn target(&self, export: &Export) -> (Option<PathBuf>, Option<DocumentId>) {
        let created = self
            .created
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&export.generation)
            .cloned();
        let (path, id) = match created {
            Some((p, id)) => (Some(p), Some(id)),
            None => (export.path.clone(), export.doc.id),
        };
        (path.map(|p| self.resolve(&p)), id)
    }

    /// Writes the edited document into its file, keeping the tags and favourite the library
    /// set on the file meanwhile. If the file was moved by this worker the save follows it.
    ///
    /// The file is only replaced when it holds the same document (its id; see
    /// [`Document::id`]) and the annotations this document was opened from or last saved as.
    /// Otherwise the edits are saved as a new capture, with a fresh id: when the file has gone
    /// missing (rather than silently recreating it), when it now holds another capture (a
    /// stale path), or when its annotations changed (a stale save must not replace newer
    /// edits). Returns the path, the version written and, for those cases, a message.
    ///
    /// Returns `None`, writing nothing, when this worker already wrote a newer save
    /// ([`Export::seq`]) of the same document into that file and the file still holds it: the
    /// older save would replace newer edits, and saving it as another capture would bring back
    /// what the user since changed or removed. The app drops an older failed save once a newer
    /// one is written ([`PendingSaves::finished`]); this covers one sent before that was known
    /// (Retry pressed while the newer save was queued).
    ///
    /// Encoding takes a while after the file was checked, so just before replacing it the file
    /// is checked again: its length and modification time against those from before it was
    /// read (cheap), then its document id and the hash of its `document.json` and
    /// `metadata.json` against what was read (see [`sc_format::Fingerprint`]), which catches a
    /// change that kept both. If it changed meanwhile, or cannot be read to tell, the edits
    /// are saved as a new capture instead, carrying the same assets. Also returns the document
    /// id written.
    fn save_document(&self, export: &Export) -> Result<Option<SaveResult>> {
        // Rendered first, so the file is read as shortly as possible before it is replaced.
        let flat = flatten(export, &self.fonts)?;
        let (target, id) = self.target(export);
        let mut contents = Contents {
            document: export.doc.clone(),
            base: Arc::clone(&export.image),
            base_png: Arc::clone(&export.base_png),
            assets: export.assets.clone(),
        };
        contents.document.id = id;
        // An unreadable file is not overwritten with the editor's possibly stale tags: the
        // save fails and is kept for retry.
        let (existing, stamp) = match &target {
            Some(path) if path.exists() => {
                let (file, stamp) = Self::current_file(path)?;
                (Some(file), stamp)
            }
            _ => (None, None),
        };
        let mut decision = match &existing {
            Some(file) => self.decide(export, &contents.document, &file.summary),
            None => Decision::New("was moved or deleted"),
        };
        if matches!(decision, Decision::Skip) {
            return Ok(None);
        }
        let read_fingerprint = existing.as_ref().map(|f| f.fingerprint.clone());
        // Assets come along only from a file of the same document.
        let mut carry = existing
            .filter(|f| contents.document.same_identity(&f.summary.document))
            .zip(id)
            .map(|(from, document)| sc_format::Carry { from, document });
        let mut note = None;
        let mut replaced = None;
        if let (Decision::Replace, Some(path)) = (decision, target.clone()) {
            if let Some(c) = &carry {
                let m = &mut contents.document.metadata;
                m.tags.clone_from(&c.from.summary.document.metadata.tags);
                m.favorite = c.from.summary.document.metadata.favorite;
            }
            let why = std::cell::Cell::new(CHANGED);
            let unchanged = || {
                #[cfg(test)]
                {
                    if let Some(hook) = self.before_replace {
                        hook(&path);
                    }
                }
                unchanged_since_read(&path, stamp, read_fingerprint.as_ref(), &why)
            };
            match sc_format::save_carrying_if(&path, &contents, &flat, carry.take(), unchanged)
                .with_context(|| format!("saving {}", path.display()))?
            {
                sc_format::Replaced::Yes => replaced = Some(path),
                sc_format::Replaced::Declined(back) => {
                    // The new capture keeps the assets the file had for unknown objects.
                    carry = back.map(|c| *c);
                    decision = Decision::New(why.get());
                    contents.document.metadata.clone_from(&export.doc.metadata);
                }
            }
        }
        let path = if let Some(path) = replaced {
            path
        } else {
            // Keep the tags the editor had: the new file is a separate capture, with its own id.
            let new_id = DocumentId::new();
            contents.document.id = Some(new_id);
            let new =
                sc_format::save_new_carrying(self.dir()?, &export.name, &contents, &flat, carry)
                    .context("saving to the library")?;
            self.path_reused(&new);
            if let (Some(old), Decision::New(why)) = (&target, decision) {
                tracing::warn!(old = %old.display(), new = %new.display(), why, "saved as a new capture");
                note = Some(format!(
                    "{} {why}; saved these edits as {}",
                    old.display(),
                    new.display()
                ));
            }
            self.created
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(export.generation, (new.clone(), new_id));
            new
        };
        let version = sc_format::document_version(&contents.document)?;
        self.written
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(export.generation, (export.seq, version.clone()));
        self.reindex(&path);
        Ok(Some((path, version, note, contents.document.id)))
    }

    /// Whether a save of `export` (as `doc`, with the id it has in the file) may replace the
    /// existing file `current`; see [`Worker::save_document`].
    fn decide(&self, export: &Export, doc: &Document, current: &sc_format::Summary) -> Decision {
        if !doc.same_identity(&current.document) {
            return Decision::New("now holds another capture");
        }
        let written = self
            .written
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&export.generation)
            .cloned();
        let holds_written = |newer: bool| {
            written
                .as_ref()
                .is_some_and(|(seq, v)| *v == current.version && (*seq > export.seq) == newer)
        };
        if holds_written(true) {
            return Decision::Skip;
        }
        // What this worker last wrote for the document counts as its own only for a save at
        // least as new.
        if export.version.as_deref() == Some(current.version.as_str()) || holds_written(false) {
            Decision::Replace
        } else {
            Decision::New(CHANGED)
        }
    }

    /// A library capture's current render: its `flattened.png`, or, when that cache is
    /// missing or unreadable, the document rendered again.
    fn read_flattened(&self, path: &Path) -> Result<RgbaImage> {
        match sc_format::read_flattened(path) {
            Ok(Some(img)) => return Ok(img),
            Ok(None) => {}
            Err(e) => {
                tracing::warn!(path = %path.display(), error = %e, "unreadable flattened.png; rendering instead");
            }
        }
        let c = sc_format::read(path).with_context(|| format!("reading {}", path.display()))?;
        sc_render::flatten(&c.document, &c.base, &self.fonts).context("rendering the image")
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
        if let Ok(Some((from, to))) = &result {
            self.path_reused(to);
            // Files created for documents follow them.
            for (p, _) in self
                .created
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .values_mut()
            {
                if sc_library::same_path(p, from) {
                    p.clone_from(to);
                }
            }
            let mut moves = self.moves.lock().unwrap_or_else(PoisonError::into_inner);
            // Earlier moves that ended at `from` now end at `to`; one that ends where it started
            // (a file moved back) is no longer needed.
            for v in moves.values_mut() {
                if sc_library::same_path(v, from) {
                    v.clone_from(to);
                }
            }
            moves.insert(from.clone(), to.clone());
            moves.retain(|k, v| !sc_library::same_path(k, v));
        }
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

/// What [`Worker::save_document`] wrote: the path, the annotations version, a message when it
/// was saved as a new capture, and the document id written.
type SaveResult = (PathBuf, String, Option<String>, Option<DocumentId>);

/// Why a save went to a new capture: the file changed after it was read
/// ([`Worker::save_document`]).
const CHANGED: &str = "was changed elsewhere";
/// Why a save went to a new capture: the file could not be read again to tell whether it
/// changed.
const UNCHECKABLE: &str = "could not be read to check it was unchanged";

/// Whether the file at `path` is still the one read before a save was encoded: first its
/// [`FileStamp`] (cheap), then its [`sc_format::Fingerprint`]. When it cannot be read to tell,
/// `why` is set to [`UNCHECKABLE`].
fn unchanged_since_read(
    path: &Path,
    stamp: Option<FileStamp>,
    fingerprint: Option<&sc_format::Fingerprint>,
    why: &std::cell::Cell<&'static str>,
) -> bool {
    let (Some(before), Some(now)) = (stamp, file_stamp(path)) else {
        why.set(UNCHECKABLE);
        return false;
    };
    if before != now {
        return false;
    }
    match sc_format::fingerprint(path) {
        Ok(f) => fingerprint == Some(&f),
        Err(e) => {
            tracing::warn!(path = %path.display(), error = %e, "cannot re-check the file before replacing it");
            why.set(UNCHECKABLE);
            false
        }
    }
}

/// A file's length and modification time, to tell whether it changed.
type FileStamp = (u64, std::time::SystemTime);

/// `path`'s [`FileStamp`], or `None` when it cannot be read.
fn file_stamp(path: &Path) -> Option<FileStamp> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.len(), m.modified().ok()?))
}

/// The file stem of `path`, as a display name.
pub fn stem_of(path: &Path) -> String {
    path.file_stem().map_or_else(
        || "capture".to_owned(),
        |s| s.to_string_lossy().into_owned(),
    )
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
mod tests;
