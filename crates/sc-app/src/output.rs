//! Where images go: the clipboard, PNGs in the library folder, and files chosen in Save as.
//! Everything here runs on one worker thread, off the UI thread.
//! (`.scln` files replace the library PNG in milestone M3.)

use std::borrow::Cow;
use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

use anyhow::{Context as _, Result};
use image::ImageEncoder as _;
use image::codecs::png::PngEncoder;
use sc_capture::RgbaImage;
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

/// Creates and returns `dir/stem.png`, or `dir/stem_2.png`, `_3`… when that name is taken.
/// The name is reserved with `create_new`, so two saves in the same second never pick the same one;
/// the reserved file is empty until [`save_png`] renames the finished image over it.
fn reserve_path(dir: &Path, stem: &str) -> Result<PathBuf> {
    for n in 1..=10_000_u32 {
        let name = if n == 1 {
            format!("{stem}.png")
        } else {
            format!("{stem}_{n}.png")
        };
        let path = dir.join(name);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(_) => return Ok(path),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e).with_context(|| format!("creating {}", path.display())),
        }
    }
    anyhow::bail!("no free file name for {stem} in {}", dir.display())
}

/// A temporary file in `dir` with a name no other save is using. It is marked hidden on Windows
/// (a leading dot alone does not hide files there).
fn create_temp(dir: &Path, stem: &str) -> Result<(PathBuf, File)> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    loop {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!(".{stem}.{}-{n}.png.part", std::process::id()));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt as _;
            const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
            options.attributes(FILE_ATTRIBUTE_HIDDEN);
        }
        match options.open(&path) {
            Ok(f) => return Ok((path, f)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e).with_context(|| format!("creating {}", path.display())),
        }
    }
}

/// Renames attempts per reserved name, and the pause between them.
const RENAME_ATTEMPTS: u32 = 5;
const RENAME_BACKOFF: Duration = Duration::from_millis(50);
/// Reserved names to try before giving up.
const NAME_ATTEMPTS: u32 = 3;

/// Moves the finished `tmp` file over the empty reservation `reserved`. Explorer, antivirus or a
/// sync client may briefly hold the new empty file open, so each rename is retried with a short
/// backoff, and if a name stays locked the next free name is reserved instead.
fn move_into_place(tmp: &Path, dir: &Path, stem: &str, mut reserved: PathBuf) -> Result<PathBuf> {
    let mut last_err = None;
    for name_attempt in 1..=NAME_ATTEMPTS {
        for attempt in 1..=RENAME_ATTEMPTS {
            match std::fs::rename(tmp, &reserved) {
                Ok(()) => return Ok(reserved),
                Err(e) => {
                    tracing::debug!(attempt, path = %reserved.display(), error = %e, "rename failed");
                    last_err = Some(e);
                    if attempt < RENAME_ATTEMPTS {
                        std::thread::sleep(RENAME_BACKOFF);
                    }
                }
            }
        }
        if name_attempt == NAME_ATTEMPTS {
            break;
        }
        // Reserve the next name while the stuck one still exists, so it is skipped, then drop
        // the stuck reservation if we can.
        let next = reserve_path(dir, stem)?;
        if let Err(e) = std::fs::remove_file(&reserved) {
            tracing::warn!(path = %reserved.display(), error = %e, "could not remove a locked placeholder");
        }
        reserved = next;
    }
    let _ = std::fs::remove_file(&reserved);
    Err(last_err.unwrap_or_else(|| io::Error::other("rename failed")))
        .with_context(|| format!("moving {} into place", tmp.display()))
}

/// Writes `img` as a PNG into `dir`, named after `t`; see [`save_png_named`].
pub fn save_png(img: &RgbaImage, dir: &Path, t: &jiff::civil::DateTime) -> Result<PathBuf> {
    save_png_named(img, dir, &file_stem(t))
}

/// Writes `img` as `dir/stem.png` (or `stem_2.png`… if taken). The final name is reserved first;
/// the image is written to a unique temporary file in the same folder and then renamed over the
/// (empty) reservation, so the PNG appears complete. On failure the files are removed.
pub fn save_png_named(img: &RgbaImage, dir: &Path, stem: &str) -> Result<PathBuf> {
    let reserved = reserve_path(dir, stem)?;
    let (tmp, file) = match create_temp(dir, stem) {
        Ok(v) => v,
        Err(e) => {
            let _ = std::fs::remove_file(&reserved);
            return Err(e);
        }
    };
    let written = (|| -> Result<()> {
        let mut w = BufWriter::new(file);
        PngEncoder::new(&mut w)
            .write_image(
                img.as_raw(),
                img.width(),
                img.height(),
                image::ExtendedColorType::Rgba8,
            )
            .with_context(|| format!("encoding {}", tmp.display()))?;
        w.into_inner()
            .map_err(io::IntoInnerError::into_error)
            .and_then(|f| f.sync_all())
            .with_context(|| format!("writing {}", tmp.display()))
    })();
    let result = written.and_then(|()| move_into_place(&tmp, dir, stem, reserved.clone()));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::remove_file(&reserved);
    }
    result
}

/// A capture waiting to be copied and saved.
#[derive(Debug)]
pub struct SaveJob {
    pub image: RgbaImage,
    pub taken: jiff::civil::DateTime,
}

/// Work for the output thread.
#[derive(Debug)]
pub enum Job {
    /// A fresh capture: copied to the clipboard and saved to the library.
    Capture(SaveJob),
    /// The edited image, flattened, to the clipboard.
    Copy(Export),
    /// The edited image, flattened, to a file the user chose.
    SaveAs { export: Export, path: PathBuf },
    /// The edited image as `<name>_edited.png` in the library folder.
    QuickExport(Export),
}

/// What a finished job reports back.
#[derive(Debug)]
pub struct Done {
    /// One line for the status toast.
    pub message: String,
    /// For a successful Save as or Export: the editor generation of the document and the
    /// document as written, so the editor can clear its "edited" mark.
    pub saved: Option<(u64, sc_core::Document)>,
    /// For a failed Export: the generation of the document that was not written.
    pub failed_export: Option<u64>,
}

/// Automatic exports of documents that are no longer open. Each is kept in memory until it is
/// written, so a failed write never silently loses the edits; failed ones can be retried.
#[derive(Debug, Default)]
pub struct PendingExports {
    waiting: Vec<Export>,
    failed: Vec<Export>,
}

impl PendingExports {
    /// Remembers `export` until a [`Done`] reports on it.
    pub fn track(&mut self, export: Export) {
        self.waiting.push(export);
    }

    /// Updates from a finished job. Returns true when an export just failed.
    pub fn finished(&mut self, done: &Done) -> bool {
        if let Some((g, _)) = &done.saved {
            self.waiting.retain(|e| e.generation != *g);
            self.failed.retain(|e| e.generation != *g);
        }
        let Some(g) = done.failed_export else {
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

    /// The failed exports, to send again; they are tracked as waiting once more.
    pub fn retry(&mut self) -> Vec<Export> {
        let again = std::mem::take(&mut self.failed);
        self.waiting.extend(again.iter().cloned());
        again
    }
}

/// Runs every save and clipboard copy on one worker thread, in order, so jobs never race for
/// the clipboard or a file name. `on_done` receives the result of each job.
pub fn spawn_saver(fonts: FontBook, on_done: impl Fn(Done) + Send + 'static) -> Sender<Job> {
    let (tx, rx) = channel::<Job>();
    std::thread::Builder::new()
        .name("capture-saver".into())
        .spawn(move || {
            for job in rx {
                on_done(run(job, &fonts));
            }
        })
        .expect("spawning the capture saver thread");
    tx
}

fn run(job: Job, fonts: &FontBook) -> Done {
    let message = |m: String| Done {
        message: m,
        saved: None,
        failed_export: None,
    };
    match job {
        Job::Capture(job) => message(process(&job)),
        Job::Copy(export) => message(
            match flatten(&export, fonts).and_then(|img| copy_to_clipboard(&img)) {
                Ok(()) => "Copied to the clipboard".to_owned(),
                Err(e) => failed("copying", &e),
            },
        ),
        Job::SaveAs { export, path } => {
            match flatten(&export, fonts).and_then(|img| save_as(&img, &path)) {
                Ok(()) => {
                    tracing::info!(path = %path.display(), "image saved");
                    Done {
                        message: format!("Saved {}", path.display()),
                        saved: Some((export.generation, export.doc)),
                        failed_export: None,
                    }
                }
                Err(e) => message(failed("saving", &e)),
            }
        }
        Job::QuickExport(export) => {
            let stem = format!("{}_edited", export.name);
            match flatten(&export, fonts)
                .and_then(|img| library_dir().and_then(|d| save_png_named(&img, &d, &stem)))
            {
                Ok(p) => {
                    tracing::info!(path = %p.display(), "image exported");
                    Done {
                        message: format!("Exported {}", p.display()),
                        saved: Some((export.generation, export.doc)),
                        failed_export: None,
                    }
                }
                Err(e) => Done {
                    failed_export: Some(export.generation),
                    ..message(failed("exporting", &e))
                },
            }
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

/// Encodes `img` in the format of `path`'s extension and writes it there: to a temporary file
/// in the same folder first, then renamed over the target, so a failed save never leaves a
/// half-written file (or destroys the old one).
pub fn save_as(img: &RgbaImage, path: &Path) -> Result<()> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default();
    let format = ExportFormat::from_extension(ext)
        .with_context(|| format!("unsupported file type {ext:?}; use PNG, JPEG, WebP or BMP"))?;
    let bytes = sc_render::encode(img, format).context("encoding the image")?;
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("image");
    let (tmp, file) = create_temp(dir, stem)?;
    let written = (|| -> Result<()> {
        let mut w = BufWriter::new(file);
        w.write_all(&bytes)
            .and_then(|()| w.into_inner().map_err(io::IntoInnerError::into_error))
            .and_then(|f| f.sync_all())
            .with_context(|| format!("writing {}", tmp.display()))?;
        std::fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// The M1 capture job: copy, then save to the library.
fn process(job: &SaveJob) -> String {
    let img = &job.image;
    let mut notes = Vec::new();
    match copy_to_clipboard(img) {
        Ok(()) => notes.push("copied".to_owned()),
        Err(e) => tracing::error!(error = format!("{e:#}"), "clipboard failed"),
    }
    match library_dir().and_then(|d| save_png(img, &d, &job.taken)) {
        Ok(p) => {
            tracing::info!(path = %p.display(), "capture saved");
            notes.push(format!("saved {}", p.display()));
        }
        Err(e) => tracing::error!(error = format!("{e:#}"), "saving failed"),
    }
    format!(
        "{}×{} capture: {}",
        img.width(),
        img.height(),
        if notes.is_empty() {
            "failed; see the log".to_owned()
        } else {
            notes.join(", ")
        }
    )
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

    /// A fresh folder under the system temp dir, removed on drop.
    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let p = std::env::temp_dir()
                .join(format!("sc-app-test-{tag}-{}-{nanos}", std::process::id()));
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn t() -> jiff::civil::DateTime {
        jiff::civil::date(2026, 3, 7).at(9, 5, 2, 0)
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
    fn save_png_round_trips_and_never_overwrites() {
        let dir = TempDir::new("save");
        let mut img = RgbaImage::new(3, 2);
        img.put_pixel(2, 1, image::Rgba([1, 2, 3, 255]));
        let a = save_png(&img, &dir.0, &t()).unwrap();
        let b = save_png(&img, &dir.0, &t()).unwrap();
        let c = save_png(&img, &dir.0, &t()).unwrap();
        assert_eq!(a.file_name().unwrap(), "2026-03-07_09-05-02.png");
        assert_eq!(b.file_name().unwrap(), "2026-03-07_09-05-02_2.png");
        assert_eq!(c.file_name().unwrap(), "2026-03-07_09-05-02_3.png");
        let back = image::open(&a).unwrap().to_rgba8();
        assert_eq!(back, img);
        assert_eq!(
            std::fs::read_dir(&dir.0).unwrap().count(),
            3,
            "no temp files left"
        );
    }

    #[test]
    fn concurrent_saves_in_the_same_second_get_distinct_names() {
        let dir = TempDir::new("race");
        let img = RgbaImage::from_pixel(64, 64, image::Rgba([9, 8, 7, 255]));
        let paths: Vec<PathBuf> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..8)
                .map(|_| s.spawn(|| save_png(&img, &dir.0, &t()).unwrap()))
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        let unique: std::collections::HashSet<_> = paths.iter().collect();
        assert_eq!(unique.len(), 8);
        for p in &paths {
            assert_eq!(image::open(p).unwrap().to_rgba8(), img);
        }
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 8);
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

    /// A placeholder held open without delete sharing (as an indexer might) cannot be renamed
    /// over, so the save retries and then moves to the next name.
    #[cfg(windows)]
    #[test]
    fn locked_placeholder_falls_back_to_the_next_name() {
        use std::os::windows::fs::OpenOptionsExt as _;
        let dir = TempDir::new("locked");
        let stem = file_stem(&t());
        let reserved = reserve_path(&dir.0, &stem).unwrap();
        let lock = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&reserved)
            .unwrap();
        let (tmp, file) = create_temp(&dir.0, &stem).unwrap();
        drop(file);
        let path = move_into_place(&tmp, &dir.0, &stem, reserved).unwrap();
        assert_eq!(path.file_name().unwrap(), "2026-03-07_09-05-02_2.png");
        assert!(!tmp.exists());
        drop(lock);
    }

    #[test]
    fn save_as_writes_each_format_and_replaces_existing_files() {
        let dir = TempDir::new("saveas");
        let img = RgbaImage::from_pixel(4, 3, image::Rgba([10, 20, 30, 255]));
        for ext in ["png", "jpg", "webp", "bmp"] {
            let path = dir.0.join(format!("out.{ext}"));
            save_as(&img, &path).unwrap();
            save_as(&img, &path).unwrap();
            assert_eq!(image::open(&path).unwrap().dimensions(), (4, 3), "{ext}");
        }
        assert!(save_as(&img, &dir.0.join("out.gif")).is_err());
        assert_eq!(
            std::fs::read_dir(&dir.0).unwrap().count(),
            4,
            "no temp files left"
        );
    }

    #[test]
    fn quick_export_and_copy_jobs_report_their_result() {
        let doc = sc_core::Document::new(sc_core::Size::new(2, 2));
        let export = Export {
            doc,
            image: std::sync::Arc::new(RgbaImage::new(3, 3)),
            name: "x".into(),
            generation: 7,
        };
        // The image does not match the document: rendering fails cleanly, nothing is written.
        let done = run(Job::QuickExport(export), &FontBook::bundled());
        assert!(
            done.message.starts_with("Failed exporting"),
            "{}",
            done.message
        );
        assert!(
            done.saved.is_none(),
            "a failed export does not count as saved"
        );
    }

    #[test]
    fn failed_save_leaves_nothing_behind() {
        let dir = TempDir::new("fail");
        // A zero-sized image cannot be encoded as PNG.
        assert!(save_png(&RgbaImage::new(0, 0), &dir.0, &t()).is_err());
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 0);
    }
}
