//! Reads and writes the `.scln` archive format: a ZIP of JSON and images.
//!
//! ```text
//! manifest.json        formatVersion, appVersion, part list
//! document.json        canvas size, crop, objects in z-order (sc_core::Document)
//! metadata.json        capture time, source app, window title, URL, monitor, DPI, tags
//! base.png             original pixels, never modified
//! flattened.png        current render, for other apps and quick preview
//! thumbnail.webp       at most 320 px wide, for the library grid
//! assets/<sha256>.png  bitmaps referenced by Image objects (the cursor, pasted images)
//! ```
//!
//! JSON entries are deflated; images are stored (they are compressed already). Bitmaps never
//! go into JSON. Saves are atomic (see [`atomic`]). Reading never trusts sizes from the file:
//! entries are read through hard limits, entry names are checked, and image decoding has
//! dimension and allocation limits.

pub mod atomic;
mod existing;
mod read;
mod write;

pub use existing::{Existing, Fingerprint, fingerprint, open_existing};
pub use read::{
    Summary, document_version, read, read_flattened, read_from, read_summary, read_thumbnail,
    read_versioned, update_metadata,
};
pub use write::{
    Carry, Replaced, save, save_carrying, save_carrying_if, save_new, save_new_carrying, write_to,
};

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use image::{ImageEncoder as _, RgbaImage};
use sc_core::{Document, ObjectKind};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

/// File extension of Screen Clone documents, without the dot.
pub const EXTENSION: &str = "scln";

/// Major version of the archive layout. Readers reject a newer major version.
pub const FORMAT_VERSION: u32 = 1;
/// Level of the renderer stamped into `manifest.json` by this build. Raised when a change
/// means renders written by an older build must not be trusted: 2 is the M4 renderer
/// (blur, pixelate, magnify, spotlight and effects). An older build opens M4 files and
/// re-saves them with placeholder renders and no stamp, so those are rendered again.
pub const RENDERER_LEVEL: u32 = 2;

/// Width of `thumbnail.webp` (narrower images keep their width).
pub const THUMBNAIL_WIDTH: u32 = 320;
/// Tallest thumbnail written, so a very tall, thin capture does not make a huge thumbnail.
pub const THUMBNAIL_MAX_HEIGHT: u32 = 2048;

pub const MANIFEST: &str = "manifest.json";
pub const DOCUMENT: &str = "document.json";
pub const METADATA: &str = "metadata.json";
pub const BASE: &str = "base.png";
pub const FLATTENED: &str = "flattened.png";
pub const THUMBNAIL: &str = "thumbnail.webp";
const ASSET_DIR: &str = "assets/";

/// Most entries an archive may have.
const MAX_ENTRIES: usize = 4096;
/// Largest JSON entry read, uncompressed.
const MAX_JSON_BYTES: u64 = 32 << 20;
/// Largest image entry read, uncompressed.
const MAX_IMAGE_BYTES: u64 = 512 << 20;
/// Largest asset (cursor, pasted bitmap) read, uncompressed.
const MAX_ASSET_BYTES: u64 = 32 << 20;
/// Largest thumbnail read, uncompressed.
pub const MAX_THUMBNAIL_BYTES: u64 = 16 << 20;
/// Most bytes decompressed from one archive in total, across all entries.
const MAX_TOTAL_BYTES: u64 = 1 << 30;
/// Most compressed bytes of assets carried into one save (see [`Carry`]); each carried entry
/// is also at most [`MAX_ASSET_BYTES`] compressed.
const MAX_CARRY_BYTES: u64 = 256 << 20;
/// Largest image accepted, per side, and the most memory a decoder may ever allocate.
const MAX_IMAGE_SIDE: u32 = 32_768;
const MAX_DECODE_ALLOC: u64 = 2 << 30;
/// What a PNG decoder may allocate beyond the RGBA pixels its header declares: the `png`
/// crate's own buffers (ancillary chunk data, an inflated ICC profile, row buffers). It is the
/// `png` crate's whole budget, set before the header is read (`image` cannot change it later),
/// so a small file whose ICC profile inflates to hundreds of megabytes stops at this.
const DECODE_SLACK: u64 = 16 << 20;

/// Why an archive could not be read or written.
#[derive(Debug, thiserror::Error)]
pub enum FormatError {
    #[error("{path}: {source}")]
    Io { path: PathBuf, source: io::Error },
    #[error("not a valid .scln archive: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("the archive has no {0}")]
    Missing(String),
    #[error("{name} is larger than the {limit}-byte limit")]
    TooLarge { name: String, limit: u64 },
    #[error("the archive decompresses to more than {0} bytes")]
    TooLargeInTotal(u64),
    #[error("the archive has too many entries ({0})")]
    TooManyEntries(usize),
    #[error("the archive has an unsafe entry name {0:?}")]
    UnsafeName(String),
    #[error(".scln format version {found} is newer than this app supports ({supported})")]
    UnsupportedVersion { found: u32, supported: u32 },
    #[error("invalid {name}: {source}")]
    Json {
        name: &'static str,
        source: serde_json::Error,
    },
    #[error(transparent)]
    Document(#[from] sc_core::DocumentError),
    #[error("invalid image {name}: {source}")]
    Image {
        name: String,
        source: image::ImageError,
    },
    #[error("an image is {found:?} but the document's canvas is {expected:?}")]
    SizeMismatch {
        found: (u32, u32),
        expected: (u32, u32),
    },
    #[error("{name} is {found:?}, not 8-bit RGBA")]
    NotRgba8 {
        name: String,
        found: image::ColorType,
    },
    #[error("asset {0} does not match its SHA-256 name")]
    BadAsset(String),
    /// Copying an entry carried from an existing file failed (see [`Carry`]); the save is
    /// written again without carried assets rather than failing.
    #[error("carrying assets from the existing file failed: {0}")]
    Carry(Box<FormatError>),
}

pub type Result<T, E = FormatError> = std::result::Result<T, E>;

fn io_err(path: &Path) -> impl FnOnce(io::Error) -> FormatError + '_ {
    move |source| FormatError::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// `manifest.json`. Unknown fields are ignored, so files from newer builds of the same major
/// version still open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub format_version: u32,
    #[serde(default)]
    pub app_version: String,
    #[serde(default)]
    pub parts: Vec<String>,
    /// Renderer level of the build that wrote `flattened.png` and the thumbnail; see
    /// [`RENDERER_LEVEL`]. Absent (0) in files from builds that predate the stamp.
    #[serde(default)]
    pub renderer: u32,
}

impl Manifest {
    /// True when the stored renders (`flattened.png`, thumbnail) were made by a renderer at
    /// least as capable as this build's, so they can be trusted. Otherwise callers render
    /// the document again.
    pub fn renders_are_current(&self) -> bool {
        self.renderer >= RENDERER_LEVEL
    }
}

/// Everything needed to save a document, and everything a full read returns.
#[derive(Debug, Clone)]
pub struct Contents {
    /// The annotations, with [`Document::metadata`] filled from `metadata.json`.
    pub document: Document,
    /// The original pixels.
    pub base: Arc<RgbaImage>,
    /// `base` encoded as PNG: the exact bytes of `base.png`, kept so a save does not encode
    /// the (never changing) base image again.
    pub base_png: Arc<[u8]>,
    /// PNG bitmaps by lowercase hex SHA-256 of their bytes; see [`Contents::add_asset`].
    pub assets: BTreeMap<String, Arc<[u8]>>,
}

impl Contents {
    /// A new document for `base`, which is encoded as PNG here.
    ///
    /// # Errors
    /// When `base` cannot be encoded (for example it is empty).
    pub fn new(document: Document, base: RgbaImage) -> Result<Self> {
        let base_png = encode_png(&base).map_err(|source| FormatError::Image {
            name: BASE.into(),
            source,
        })?;
        Ok(Self {
            document,
            base: Arc::new(base),
            base_png: base_png.into(),
            assets: BTreeMap::new(),
        })
    }

    /// Stores a PNG bitmap and returns the hash an Image object refers to it by. Adding the
    /// same bytes twice stores them once.
    pub fn add_asset(&mut self, png: Vec<u8>) -> String {
        let hash = sha256_hex(&png);
        self.assets
            .entry(hash.clone())
            .or_insert_with(|| png.into());
        hash
    }
}

/// Lowercase hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    Sha256::digest(bytes)
        .iter()
        .fold(String::with_capacity(64), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

fn is_hash(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn asset_name(hash: &str) -> String {
    format!("{ASSET_DIR}{hash}.png")
}

/// The hash in an asset entry name `assets/<sha256>.png`, if it is one.
fn asset_hash(name: &str) -> Option<&str> {
    name.strip_prefix(ASSET_DIR)?
        .strip_suffix(".png")
        .filter(|h| is_hash(h))
}

/// The asset hashes the document's Image objects refer to, without duplicates.
fn referenced_assets(doc: &Document) -> std::collections::BTreeSet<&str> {
    doc.objects
        .iter()
        .filter_map(|o| match &o.kind {
            ObjectKind::Image { asset, .. } => Some(asset.as_str()),
            _ => None,
        })
        .collect()
}

/// Fast PNG encoding: captures compress well even at the fastest setting, and saves must be
/// quick.
fn encode_png(img: &RgbaImage) -> Result<Vec<u8>, image::ImageError> {
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new_with_quality(
        &mut out,
        image::codecs::png::CompressionType::Fast,
        image::codecs::png::FilterType::Adaptive,
    )
    .write_image(
        img.as_raw(),
        img.width(),
        img.height(),
        image::ExtendedColorType::Rgba8,
    )?;
    Ok(out)
}

/// The thumbnail of `flattened`: [`THUMBNAIL_WIDTH`] wide at most, as lossless WebP.
///
/// # Errors
/// When `flattened` is empty or encoding fails.
pub fn thumbnail(flattened: &RgbaImage) -> Result<Vec<u8>, image::ImageError> {
    let (w, h) = flattened.dimensions();
    let scaled = |n: u32, num: u32, den: u32| {
        u32::try_from(u64::from(n) * u64::from(num) / u64::from(den.max(1)))
            .unwrap_or(u32::MAX)
            .max(1)
    };
    let mut tw = w.clamp(1, THUMBNAIL_WIDTH);
    let mut th = scaled(h, tw, w);
    if th > THUMBNAIL_MAX_HEIGHT {
        // Too tall at full width: fit the height and narrow the width to keep the aspect.
        th = THUMBNAIL_MAX_HEIGHT;
        tw = scaled(w, th, h).min(tw);
    }
    let small;
    let img = if (tw, th) == (w, h) {
        flattened
    } else {
        small = image::imageops::resize(flattened, tw, th, image::imageops::FilterType::Triangle);
        &small
    };
    let mut out = Vec::new();
    image::codecs::webp::WebPEncoder::new_lossless(&mut out).write_image(
        img.as_raw(),
        img.width(),
        img.height(),
        image::ExtendedColorType::Rgba8,
    )?;
    Ok(out)
}

fn json<T: Serialize>(name: &'static str, value: &T) -> Result<Vec<u8>> {
    serde_json::to_vec_pretty(value).map_err(|source| FormatError::Json { name, source })
}

#[cfg(test)]
mod tests;
