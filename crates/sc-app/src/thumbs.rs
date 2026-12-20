//! Library thumbnails as egui textures, read from each `.scln` file's `thumbnail.webp` on a
//! background thread and cached by path and file version.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};

/// Most textures kept; the least recently shown are dropped first.
const CAPACITY: usize = 400;

/// A decoded thumbnail, or `None` when the file has none or it could not be read.
type Decoded = (PathBuf, i64, Option<ColorImage>);

#[derive(Default)]
struct Inner {
    /// Path → (file version, texture, last frame it was asked for).
    cache: HashMap<PathBuf, (i64, Option<TextureHandle>, u64)>,
    /// Requests sent and not yet answered, with the version asked for.
    pending: HashMap<PathBuf, i64>,
    ready: Vec<Decoded>,
}

/// A shared, cheaply cloned handle to the thumbnail cache.
#[derive(Clone)]
pub struct Thumbnails {
    inner: Arc<Mutex<Inner>>,
    requests: Sender<(PathBuf, i64)>,
}

impl std::fmt::Debug for Thumbnails {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Thumbnails").finish_non_exhaustive()
    }
}

/// Reads and decodes the thumbnail of `path`.
pub fn load(path: &Path) -> Option<ColorImage> {
    let bytes = match sc_format::read_thumbnail(path) {
        Ok(Some(b)) => b,
        // Missing, or stored by an older renderer that drew this document differently: render
        // the document again.
        Ok(None) => return render(path),
        Err(e) => {
            tracing::debug!(path = %path.display(), error = %e, "no thumbnail");
            return None;
        }
    };
    decode(&bytes)
        .inspect_err(|e| tracing::debug!(path = %path.display(), error = %e, "bad thumbnail"))
        .ok()
}

/// A thumbnail made by rendering the document, for files whose stored one cannot be trusted.
fn render(path: &Path) -> Option<ColorImage> {
    static FONTS: std::sync::OnceLock<sc_render::FontBook> = std::sync::OnceLock::new();
    let c = sc_format::read(path).ok()?;
    let img = sc_render::flatten(
        &c.document,
        &c.base,
        FONTS.get_or_init(sc_render::FontBook::bundled),
    )
    .ok()?;
    let bytes = sc_format::thumbnail(&img).ok()?;
    decode(&bytes).ok()
}

/// Decodes thumbnail bytes, refusing anything larger than a thumbnail can be (320 × 2048)
/// before allocating for it, so a crafted file cannot make the UI thread upload a huge
/// texture.
pub fn decode(bytes: &[u8]) -> image::ImageResult<ColorImage> {
    let mut reader =
        image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::WebP);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(sc_format::THUMBNAIL_WIDTH);
    limits.max_image_height = Some(sc_format::THUMBNAIL_MAX_HEIGHT);
    limits.max_alloc = Some(
        u64::from(sc_format::THUMBNAIL_WIDTH) * u64::from(sc_format::THUMBNAIL_MAX_HEIGHT) * 8,
    );
    reader.limits(limits);
    let img = reader.decode()?.to_rgba8();
    Ok(ColorImage::from_rgba_unmultiplied(
        [img.width() as usize, img.height() as usize],
        img.as_raw(),
    ))
}

impl Thumbnails {
    /// Starts the loader thread; it wakes `ctx` whenever a thumbnail is ready.
    pub fn new(ctx: &egui::Context) -> Self {
        let inner = Arc::new(Mutex::new(Inner::default()));
        let (requests, rx) = channel::<(PathBuf, i64)>();
        let shared = Arc::clone(&inner);
        let wake = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("thumbnails".into())
            .spawn(move || {
                for (path, version) in rx {
                    let img = load(&path);
                    shared
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .ready
                        .push((path, version, img));
                    wake.request_repaint();
                }
            });
        if let Err(e) = spawned {
            tracing::error!(error = %e, "could not start the thumbnail loader");
        }
        Self { inner, requests }
    }

    /// The thumbnail of `path` at `version` (its modification time), if loaded. Starts loading
    /// it otherwise, returning an older version meanwhile.
    pub fn get(&self, ctx: &egui::Context, path: &Path, version: i64) -> Option<TextureHandle> {
        let frame = ctx.cumulative_frame_nr();
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        for (p, v, img) in std::mem::take(&mut inner.ready) {
            if inner.pending.get(&p) == Some(&v) {
                inner.pending.remove(&p);
            }
            let tex =
                img.map(|i| ctx.load_texture(p.display().to_string(), i, TextureOptions::LINEAR));
            inner.cache.insert(p, (v, tex, frame));
        }
        let (fresh, tex) = match inner.cache.get_mut(path) {
            Some(entry) => {
                entry.2 = frame;
                (entry.0 == version, entry.1.clone())
            }
            None => (false, None),
        };
        if !fresh && inner.pending.get(path) != Some(&version) {
            inner.pending.insert(path.to_path_buf(), version);
            let _ = self.requests.send((path.to_path_buf(), version));
        }
        if inner.cache.len() > CAPACITY {
            let mut by_age: Vec<(u64, PathBuf)> = inner
                .cache
                .iter()
                .map(|(p, (_, _, used))| (*used, p.clone()))
                .collect();
            by_age.sort();
            for (_, p) in by_age.into_iter().take(inner.cache.len() - CAPACITY) {
                inner.cache.remove(&p);
            }
        }
        tex
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_the_thumbnail_of_a_capture_and_tolerates_bad_files() {
        let dir = tempfile::tempdir().unwrap();
        let img = image::RgbaImage::from_pixel(640, 320, image::Rgba([1, 2, 3, 255]));
        let c = sc_format::Contents::new(sc_core::Document::new(sc_core::Size::new(640, 320)), img)
            .unwrap();
        let path = sc_format::save_new(dir.path(), "x", &c, &c.base).unwrap();
        let t = load(&path).unwrap();
        assert_eq!(t.resolution(), [320, 160]);
        std::fs::write(dir.path().join("bad.scln"), b"nope").unwrap();
        assert!(load(&dir.path().join("bad.scln")).is_none());
        assert!(load(&dir.path().join("missing.scln")).is_none());
    }

    #[test]
    fn oversized_thumbnails_are_refused() {
        let encode = |w: u32, h: u32| {
            use image::ImageEncoder as _;
            let img = image::RgbaImage::new(w, h);
            let mut out = Vec::new();
            image::codecs::webp::WebPEncoder::new_lossless(&mut out)
                .write_image(img.as_raw(), w, h, image::ExtendedColorType::Rgba8)
                .unwrap();
            out
        };
        assert!(decode(&encode(320, 2048)).is_ok());
        assert!(decode(&encode(321, 10)).is_err());
        assert!(decode(&encode(10, 2049)).is_err());
        assert!(decode(b"not webp").is_err());
    }

    #[test]
    fn get_loads_in_the_background_and_caches() {
        let dir = tempfile::tempdir().unwrap();
        let img = image::RgbaImage::from_pixel(8, 4, image::Rgba([1, 2, 3, 255]));
        let c = sc_format::Contents::new(sc_core::Document::new(sc_core::Size::new(8, 4)), img)
            .unwrap();
        let path = sc_format::save_new(dir.path(), "x", &c, &c.base).unwrap();
        let ctx = egui::Context::default();
        let thumbs = Thumbnails::new(&ctx);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let tex = loop {
            if let Some(t) = thumbs.get(&ctx, &path, 1) {
                break t;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "thumbnail never loaded"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert_eq!(tex.resolution(), [8, 4]);
        // Same version: served from the cache, no new request.
        assert!(thumbs.get(&ctx, &path, 1).is_some());
        assert!(thumbs.inner.lock().unwrap().pending.is_empty());
    }
}
