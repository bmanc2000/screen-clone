//! Where images and documents go: `.scln` files in the library, the clipboard, and files
//! chosen in Save as. Everything here runs on one worker thread, off the UI thread, in order,
//! so jobs never race for the clipboard or a file.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use sc_capture::RgbaImage;
use sc_core::{Document, DocumentId};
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

/// How much memory saves not yet written may hold before new captures are refused; see
/// [`PendingSaves::is_full`].
pub const MAX_UNSAVED_BYTES: u64 = 512 << 20;

/// Saves the app must not lose: documents that are no longer open (replaced by another
/// capture), and fresh captures whose file could not be written. Each is kept in memory until
/// it is written; failed ones can be retried. A newer save of the same document (generation)
/// supersedes an older failed one.
///
/// Unwritten saves are never dropped to save memory. Instead, once they hold more than a limit
/// ([`MAX_UNSAVED_BYTES`]), the app refuses to take new captures until they are written, so
/// memory stays bounded while the library folder cannot be written. Everything not yet
/// confirmed written counts: failed saves, saves sent and waiting for their result (a retry
/// included), and captures on their way to their first file.
#[derive(Debug)]
pub struct PendingSaves {
    waiting: Vec<Export>,
    failed: Vec<Export>,
    /// Captures sent and not yet reported back: [`CaptureJob::id`] → pixel bytes.
    capturing: HashMap<u64, u64>,
    limit: u64,
    /// The output worker has stopped: nothing sent will report back, and nothing can be saved.
    stopped: bool,
    /// Captures that were on their way to the worker when it stopped ([`CaptureJob::id`]):
    /// their pixels went with the job, so they are lost unless a result still arrives.
    lost_captures: HashSet<u64>,
}

impl Default for PendingSaves {
    fn default() -> Self {
        Self::with_limit(MAX_UNSAVED_BYTES)
    }
}

/// The memory `export` holds: its pixels, its PNG and its assets.
fn export_bytes(export: &Export) -> u64 {
    let assets: usize = export.assets.values().map(|a| a.len()).sum();
    u64::try_from(export.image.as_raw().len() + export.base_png.len() + assets).unwrap_or(u64::MAX)
}

impl PendingSaves {
    /// Tracks saves, refusing new captures once unwritten ones hold more than `limit` bytes.
    pub fn with_limit(limit: u64) -> Self {
        Self {
            waiting: Vec::new(),
            failed: Vec::new(),
            capturing: HashMap::new(),
            limit,
            stopped: false,
            lost_captures: HashSet::new(),
        }
    }

    /// The memory held by everything not yet confirmed written: failed and waiting saves, and
    /// captures in flight.
    pub fn unsaved_bytes(&self) -> u64 {
        let saves: u64 = self
            .waiting
            .iter()
            .chain(&self.failed)
            .map(export_bytes)
            .sum();
        saves.saturating_add(self.capturing.values().sum())
    }

    /// True when unwritten saves hold more memory than the limit: new captures are refused
    /// until they are written (see [`PendingSaves::refusal`]).
    pub fn is_full(&self) -> bool {
        self.unsaved_bytes() > self.limit
    }

    /// Why a capture is refused: when [`PendingSaves::is_full`], or always once saving is
    /// unavailable ([`PendingSaves::saving_stopped`]), since a capture could not be saved.
    pub fn refusal(&self) -> Option<String> {
        if self.stopped {
            return Some(format!("Capture refused. {}", self.stopped_message()));
        }
        self.is_full().then(|| {
            let mib = self.unsaved_bytes() >> 20;
            if self.failed.is_empty() {
                format!(
                    "Capture refused: captures and edits still being saved hold {mib} MiB of \
                     memory. Wait for them to finish saving, then capture again."
                )
            } else {
                format!(
                    "Capture refused: {} capture(s) or earlier edits that could not be saved, \
                     and any still being saved, hold {mib} MiB of memory. Make the library \
                     folder writable and press Retry, then capture again.",
                    self.failed.len()
                )
            }
        })
    }

    /// Why nothing can be saved once the worker has stopped: what could not be saved (still
    /// in memory, but unsaveable until the app restarts) and what was lost.
    pub fn stopped_message(&self) -> String {
        let mut why = format!(
            "Saving is unavailable because the output thread stopped (see the log). {} \
             capture(s) or earlier edits could not be saved.",
            self.failed.len()
        );
        if !self.lost_captures.is_empty() {
            let _ = write!(
                why,
                " {} capture(s) still being saved were lost.",
                self.lost_captures.len()
            );
        }
        why
    }

    /// Remembers a capture sent to the worker, holding `bytes`, until its [`Done`] arrives.
    pub fn track_capture(&mut self, id: u64, bytes: u64) {
        self.capturing.insert(id, bytes);
    }

    /// Remembers `export`, which has been sent, until a [`Done`] reports on it.
    pub fn track(&mut self, export: Export) {
        self.supersede(&export);
        self.waiting.push(export);
    }

    /// Remembers `export`, which has not been written, for [`PendingSaves::retry`].
    pub fn track_failed(&mut self, export: Export) {
        self.supersede(&export);
        self.failed.push(export);
    }

    /// Drops failed saves of the same document older than `newer`.
    fn supersede(&mut self, newer: &Export) {
        self.failed
            .retain(|e| e.generation != newer.generation || e.seq > newer.seq);
    }

    /// Updates from a finished job. Returns true when a tracked save just failed (and nothing
    /// newer of the same document is pending).
    pub fn finished(&mut self, done: &Done) -> bool {
        if let Some(id) = done.capture {
            self.capturing.remove(&id);
            self.lost_captures.remove(&id);
        }
        if let Some(seq) = done.superseded_save {
            self.waiting.retain(|e| e.seq != seq);
            self.failed.retain(|e| e.seq != seq);
        }
        if let Some(s) = &done.saved {
            self.waiting.retain(|e| e.seq != s.seq);
            self.failed
                .retain(|e| e.generation != s.generation || e.seq > s.seq);
        }
        let Some(seq) = done.failed_save else {
            return false;
        };
        let Some(i) = self.waiting.iter().position(|e| e.seq == seq) else {
            return false;
        };
        let export = self.waiting.remove(i);
        let newer = self
            .waiting
            .iter()
            .chain(&self.failed)
            .any(|e| e.generation == export.generation && e.seq > export.seq);
        if newer {
            return false;
        }
        self.track_failed(export);
        true
    }

    pub fn failed_count(&self) -> usize {
        self.failed.len()
    }

    /// True while any tracked save or capture has not been written.
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.waiting.is_empty() && self.failed.is_empty() && self.capturing.is_empty()
    }

    /// The failed saves, to send again; they are tracked as waiting once more.
    pub fn retry(&mut self) -> Vec<Export> {
        let again = std::mem::take(&mut self.failed);
        self.waiting.extend(again.iter().cloned());
        again
    }

    /// The tracked save `seq` could not be sent (the worker has stopped): it is failed again,
    /// so it stays offered for retry instead of waiting forever for a result.
    pub fn unsent(&mut self, seq: u64) {
        if let Some(i) = self.waiting.iter().position(|e| e.seq == seq) {
            let export = self.waiting.remove(i);
            self.track_failed(export);
        }
    }

    /// The output worker has stopped; see [`PendingSaves::refusal`]. Saves waiting for a
    /// result will never get one: they are failed (kept in memory, counted in the message).
    /// Captures in flight went with their jobs and are counted as lost.
    pub fn saving_stopped(&mut self) {
        self.stopped = true;
        let mut waiting = std::mem::take(&mut self.waiting);
        waiting.sort_by_key(|e| e.seq);
        for export in waiting {
            // As in `finished`: a newer failed save of the same document holds these edits.
            let newer = self
                .failed
                .iter()
                .any(|e| e.generation == export.generation && e.seq > export.seq);
            if !newer {
                self.track_failed(export);
            }
        }
        self.lost_captures
            .extend(self.capturing.drain().map(|(id, _)| id));
    }

    /// A tracked document's path moved (to or from the trash).
    pub fn retarget(&mut self, from: &Path, to: &Path) {
        for e in self.waiting.iter_mut().chain(&mut self.failed) {
            if e.path
                .as_deref()
                .is_some_and(|p| sc_library::same_path(p, from))
            {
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

/// The output worker thread and the queue feeding it.
#[derive(Debug)]
pub struct Saver {
    tx: Sender<Job>,
    handle: Option<JoinHandle<()>>,
}

/// Runs every job on one worker thread, in order. `on_done` receives the result of each.
///
/// # Panics
/// When the thread cannot be started.
pub fn spawn_saver(worker: Worker, on_done: impl Fn(Done) + Send + 'static) -> Saver {
    let (tx, rx) = channel::<Job>();
    let handle = std::thread::Builder::new()
        .name("capture-saver".into())
        .spawn(move || {
            for job in rx {
                if matches!(job, Job::Shutdown) {
                    break;
                }
                on_done(worker.run(job));
            }
        })
        .expect("spawning the capture saver thread");
    Saver {
        tx,
        handle: Some(handle),
    }
}

impl Saver {
    /// False once the worker thread has ended (it panicked, or [`Saver::finish`] ran).
    pub fn is_alive(&self) -> bool {
        self.handle.as_ref().is_some_and(|h| !h.is_finished())
    }

    /// Queues `job`. False when the worker has stopped.
    pub fn send(&self, job: Job) -> bool {
        self.handle.is_some() && self.tx.send(job).is_ok()
    }

    /// A sender for other threads (the Save as dialog).
    pub fn sender(&self) -> Sender<Job> {
        self.tx.clone()
    }

    /// Lets the worker finish every job queued so far, then stops it, waiting at most
    /// `timeout`. Returns false (and logs) if it did not finish in time. Jobs sent after this
    /// are dropped.
    pub fn finish(&mut self, timeout: Duration) -> bool {
        let Some(handle) = self.handle.take() else {
            return true;
        };
        if self.tx.send(Job::Shutdown).is_err() {
            return handle.is_finished();
        }
        let deadline = Instant::now() + timeout;
        while !handle.is_finished() {
            if Instant::now() >= deadline {
                tracing::error!("the output worker did not finish its queued jobs in time");
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = handle.join();
        true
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
        let stored = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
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
}
