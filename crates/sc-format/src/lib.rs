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

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufReader, Cursor, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use image::{ImageEncoder as _, RgbaImage};
use sc_core::{Document, DocumentId, Metadata, ObjectKind};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

/// File extension of Screen Clone documents, without the dot.
pub const EXTENSION: &str = "scln";

/// Major version of the archive layout. Readers reject a newer major version.
pub const FORMAT_VERSION: u32 = 1;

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

/// An existing `.scln`, opened before a save replaces it or saves beside it: what it holds
/// (read once, from the open file), and the open archive, so that entries this build does not
/// read can be carried into the save from the very file that was checked (see [`Carry`]).
pub struct Existing {
    archive: Archive<Source>,
    /// The open file (another handle to it) and its length and modification time when it was
    /// read, to tell whether it was changed in place since; `None` for an archive in memory.
    file: Option<(File, Option<(u64, std::time::SystemTime)>)>,
    /// The file's manifest, document and metadata, and its version.
    pub summary: Summary,
    /// See [`fingerprint`]: compare with a fresh one to tell whether the file changed since.
    pub fingerprint: Fingerprint,
}

/// Where an [`Existing`] archive is read from: its open file, or an archive this build just
/// encoded from it (see [`Replaced::Declined`]).
enum Source {
    File(BufReader<File>),
    Memory(Cursor<Vec<u8>>),
}

impl Read for Source {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::File(r) => r.read(buf),
            Self::Memory(r) => r.read(buf),
        }
    }
}

impl Seek for Source {
    fn seek(&mut self, pos: io::SeekFrom) -> io::Result<u64> {
        match self {
            Self::File(r) => r.seek(pos),
            Self::Memory(r) => r.seek(pos),
        }
    }
}

/// A file's length and modification time, through an open handle.
fn handle_stamp(file: &File) -> Option<(u64, std::time::SystemTime)> {
    let m = file.metadata().ok()?;
    Some((m.len(), m.modified().ok()?))
}

impl Existing {
    fn new(archive: Archive<Source>, file: Option<File>) -> Result<Self> {
        let file = file.map(|f| {
            let stamp = handle_stamp(&f);
            (f, stamp)
        });
        let mut archive = archive;
        let summary = archive.summary()?;
        let fingerprint = archive.fingerprint()?;
        Ok(Self {
            archive,
            file,
            summary,
            fingerprint,
        })
    }

    /// True while what this reads is still what was read when it was opened: the open file
    /// was not changed in place since (its length, modification time and [`Fingerprint`]).
    /// A file replaced by another one (a rename) stays unchanged here: the handle still reads
    /// the file that was opened.
    fn unchanged(&mut self) -> bool {
        if let Some((file, stamp)) = &self.file
            && (stamp.is_none() || handle_stamp(file) != *stamp)
        {
            return false;
        }
        self.archive
            .fingerprint()
            .is_ok_and(|f| f == self.fingerprint)
    }
}

impl std::fmt::Debug for Existing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Existing")
            .field("summary", &self.summary)
            .finish_non_exhaustive()
    }
}

/// Opens the `.scln` at `path` and reads its summary (as [`read_summary`]), keeping it open.
///
/// # Errors
/// As [`read_summary`].
pub fn open_existing(path: &Path) -> Result<Existing> {
    let file = File::open(path).map_err(io_err(path))?;
    let handle = file.try_clone().map_err(io_err(path))?;
    let archive = Archive::new(Source::File(BufReader::new(file)))?;
    Existing::new(archive, Some(handle))
}

/// What a file says about its document: the document id, and a hash of `document.json` and
/// `metadata.json` (annotations, tags and the rest) exactly as stored. Both are small, so this
/// is cheap to read again just before replacing a file, to tell whether another program
/// changed it, even when its length and modification time stayed the same.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fingerprint {
    pub id: Option<DocumentId>,
    hash: Vec<u8>,
}

/// Reads the [`Fingerprint`] of the `.scln` at `path`.
///
/// # Errors
/// When the archive or those entries cannot be read.
pub fn fingerprint(path: &Path) -> Result<Fingerprint> {
    open(path)?.fingerprint()
}

/// Assets to carry into a save from an existing file of the same document: while the document
/// holds objects of types this build does not know, every `assets/` entry of `from` that the
/// save does not write itself is copied raw (never decompressed or checked), so assets this
/// build skipped on reading (over a limit, corrupt) survive for the newer build that wrote
/// them. Nothing is carried unless `from` holds the document `document` (its id), so assets
/// never move between captures.
#[derive(Debug)]
pub struct Carry {
    pub from: Existing,
    /// The id the saved document has in `from`.
    pub document: DocumentId,
}

impl Carry {
    /// The `assets/` entry names to copy from `from`, and their size in total (compressed data
    /// plus comments and extra fields): none
    /// unless `doc` has unknown objects and `from` holds the same document; never one in
    /// `written`. Names come from the central directory, and only those entries are opened.
    /// An entry that cannot be opened, claims more data than the file holds, or is over
    /// [`MAX_ASSET_BYTES`] compressed is skipped;
    /// the rest are taken in name order while they add up to at most `cap`. Everything skipped
    /// is logged, so a damaged or crafted file can neither fail the save nor grow it without
    /// limit.
    fn names(
        &mut self,
        doc: &Document,
        written: &[(String, &Arc<[u8]>)],
        cap: u64,
    ) -> (Vec<String>, u64) {
        if doc.unknown_objects.is_empty() {
            return (Vec::new(), 0);
        }
        if self.from.summary.document.id != Some(self.document) {
            tracing::warn!("not carrying assets from a file that holds another document");
            return (Vec::new(), 0);
        }
        let zip = &mut self.from.archive.zip;
        let mut candidates: Vec<String> = zip
            .file_names()
            .filter_map(|n| n.ok().map(std::borrow::Cow::into_owned))
            .filter(|n| asset_hash(n).is_some() && !written.iter().any(|(w, _)| w == n))
            .collect();
        candidates.sort_unstable();
        candidates.dedup();
        // Entry data ends where the central directory starts; one claiming more would be
        // copied short, leaving a damaged entry in the save.
        let dir_start = zip.central_directory_start();
        let mut names = Vec::new();
        let (mut total, mut dropped, mut dropped_bytes) = (0_u64, 0_usize, 0_u64);
        for name in candidates {
            let size = match zip.index_for_name(&name).map(|i| zip.by_index_raw(i)) {
                Some(Ok(entry)) => {
                    let size = entry.compressed_size();
                    let end = entry.data_start().and_then(|s| s.checked_add(size));
                    if end.is_none_or(|end| end > dir_start) {
                        tracing::warn!(name, "not carrying an asset whose data overruns its file");
                        continue;
                    }
                    // The copy keeps the entry's comment and extra fields (in both headers),
                    // so they count toward the caps and the reserve too.
                    let extra = entry.extra_data().map_or(0, |e| e.len());
                    let overhead = entry.comment_raw().len().saturating_add(extra * 2);
                    size.saturating_add(u64::try_from(overhead).unwrap_or(u64::MAX))
                }
                Some(Err(e)) => {
                    tracing::warn!(name, error = %e, "not carrying an unreadable asset");
                    continue;
                }
                None => continue,
            };
            if size > MAX_ASSET_BYTES || total.saturating_add(size) > cap {
                dropped += 1;
                dropped_bytes = dropped_bytes.saturating_add(size);
                continue;
            }
            total += size;
            names.push(name);
        }
        if dropped > 0 {
            tracing::warn!(
                dropped,
                bytes = dropped_bytes,
                cap,
                "not carrying assets beyond the size caps"
            );
        }
        (names, total)
    }
}

/// Writes the archive for `contents` to `w`. `flattened` is the current render, from which the
/// thumbnail is made.
///
/// # Errors
/// When the document is invalid, does not match the base image, refers to a missing asset, or
/// writing fails.
pub fn write_to<W: Write + Seek>(w: W, contents: &Contents, flattened: &RgbaImage) -> Result<W> {
    write_archive(w, contents, flattened, None, MAX_CARRY_BYTES, |_, _| {})
}

/// [`write_to`], carrying assets from an existing file of the same document (see [`Carry`]),
/// at most `carry_cap` compressed bytes of them. `reserve` is given the archive's estimated
/// size before anything is written to `w`. A failure while copying carried entries is a
/// [`FormatError::Carry`].
fn write_archive<W: Write + Seek>(
    mut w: W,
    contents: &Contents,
    flattened: &RgbaImage,
    mut carry: Option<&mut Carry>,
    carry_cap: u64,
    reserve: impl FnOnce(&mut W, usize),
) -> Result<W> {
    let doc = &contents.document;
    let doc_json = doc.to_json()?;
    let expected = (doc.canvas.width, doc.canvas.height);
    if contents.base.dimensions() != expected {
        return Err(FormatError::SizeMismatch {
            found: contents.base.dimensions(),
            expected,
        });
    }
    // Objects of types this build does not know may refer to assets too, in ways it cannot
    // see: while there are any, every asset is kept. Otherwise only referenced ones are
    // written, so assets of deleted objects are dropped.
    let mut wanted = referenced_assets(doc);
    if !doc.unknown_objects.is_empty() {
        wanted.extend(contents.assets.keys().map(String::as_str));
    }
    let mut assets = Vec::new();
    for hash in wanted {
        let bytes = contents
            .assets
            .get(hash)
            .ok_or_else(|| FormatError::Missing(asset_name(hash)))?;
        if !is_hash(hash) || sha256_hex(bytes) != hash {
            return Err(FormatError::BadAsset(hash.to_owned()));
        }
        assets.push((asset_name(hash), bytes));
    }
    let (carried, carried_bytes) = match carry.as_deref_mut() {
        Some(c) => c.names(doc, &assets, carry_cap),
        None => (Vec::new(), 0),
    };
    let entry_count = 6 + assets.len() + carried.len();
    if entry_count > MAX_ENTRIES {
        return Err(FormatError::TooManyEntries(entry_count));
    }
    let image_err = |name: &str| {
        let name = name.to_owned();
        move |source| FormatError::Image { name, source }
    };
    let flattened_png = encode_png(flattened).map_err(image_err(FLATTENED))?;
    let thumb = thumbnail(flattened).map_err(image_err(THUMBNAIL))?;

    let mut parts: Vec<String> = [DOCUMENT, METADATA, BASE, FLATTENED, THUMBNAIL]
        .into_iter()
        .map(str::to_owned)
        .collect();
    parts.extend(assets.iter().map(|(n, _)| n.clone()));
    parts.extend(carried.iter().cloned());
    let manifest = Manifest {
        format_version: FORMAT_VERSION,
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
        parts,
    };

    let deflated = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .large_file(false);
    let stored = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .large_file(true);
    let manifest_json = json(MANIFEST, &manifest)?;
    let metadata_json = json(METADATA, &doc.metadata)?;
    let entries: [(&str, &[u8], SimpleFileOptions); 6] = [
        (MANIFEST, &manifest_json, deflated),
        (DOCUMENT, doc_json.as_bytes(), deflated),
        (METADATA, &metadata_json, deflated),
        (BASE, &contents.base_png, stored),
        (FLATTENED, &flattened_png, stored),
        (THUMBNAIL, &thumb, stored),
    ];
    // Reserved up front, so an in-memory archive is not grown by doubling: stored entries and
    // carried ones at their size, JSON uncompressed (an upper bound), plus headers per entry.
    let estimate = entries.iter().map(|(_, b, _)| b.len()).sum::<usize>()
        + assets.iter().map(|(_, b)| b.len()).sum::<usize>()
        + usize::try_from(carried_bytes).unwrap_or(usize::MAX)
        + entry_count * 256;
    reserve(&mut w, estimate);
    let mut zip = ZipWriter::new(w);
    for (name, bytes, options) in entries {
        zip.start_file(name, options)?;
        zip.write_all(bytes).map_err(zip::result::ZipError::Io)?;
    }
    for (name, bytes) in assets {
        zip.start_file(name, stored)?;
        zip.write_all(bytes).map_err(zip::result::ZipError::Io)?;
    }
    if let Some(c) = carry {
        let source = &mut c.from.archive.zip;
        for name in &carried {
            let copied = source
                .index_for_name(name)
                .ok_or(zip::result::ZipError::FileNotFound)
                .and_then(|i| zip.raw_copy_file(source.by_index_raw(i)?));
            copied.map_err(|e| FormatError::Carry(Box::new(e.into())))?;
        }
    }
    Ok(zip.finish()?)
}

/// Encodes the archive for a save into memory, carrying assets from `carry` (see [`Carry`]).
/// If copying them fails (a damaged file), it is encoded again without any, with a warning:
/// the save matters more than assets this build cannot use.
fn encode_carrying(
    contents: &Contents,
    flattened: &RgbaImage,
    carry: Option<&mut Carry>,
) -> Result<Vec<u8>> {
    let reserve = |c: &mut Cursor<Vec<u8>>, n: usize| c.get_mut().reserve(n);
    let encode = |carry: Option<&mut Carry>| {
        write_archive(
            Cursor::new(Vec::new()),
            contents,
            flattened,
            carry,
            MAX_CARRY_BYTES,
            reserve,
        )
        .map(Cursor::into_inner)
    };
    let mut carry = carry;
    match encode(carry.as_deref_mut()) {
        Err(FormatError::Carry(e)) => {
            tracing::warn!(error = %e, "saving without carried assets");
            encode(None)
        }
        // Copied raw, carried entries are not checked: if the file was changed in place while
        // they were copied, they may be anything, so they are dropped.
        Ok(_) if carry.is_some_and(|c| !c.from.unchanged()) => {
            tracing::warn!("the file changed while its assets were carried; saving without them");
            encode(None)
        }
        r => r,
    }
}

/// Saves `contents` to `path`, atomically replacing any existing file.
///
/// # Errors
/// See [`write_to`]; on any error `path` is left as it was.
pub fn save(path: &Path, contents: &Contents, flattened: &RgbaImage) -> Result<()> {
    save_carrying(path, contents, flattened, None)
}

/// [`save`], carrying assets from `carry` (see [`Carry`]). The existing file is closed before
/// `path` is replaced (it may be `path` itself).
///
/// # Errors
/// See [`save`].
pub fn save_carrying(
    path: &Path,
    contents: &Contents,
    flattened: &RgbaImage,
    carry: Option<Carry>,
) -> Result<()> {
    save_carrying_if(path, contents, flattened, carry, || true).map(drop)
}

/// What [`save_carrying_if`] did.
#[derive(Debug)]
pub enum Replaced {
    /// `path` was replaced.
    Yes,
    /// Nothing was written. The carry is handed back, to save elsewhere with it: it now reads
    /// from the archive just encoded (in memory), since the file itself has changed meanwhile.
    /// That archive usually holds the carried entries as they were when the file was read, but
    /// if the file was changed in place during the encode (or copying them failed) they were
    /// dropped from it, so the new capture then lacks the unknown objects' assets. The original
    /// file is not replaced and keeps them.
    Declined(Option<Box<Carry>>),
}

/// [`save_carrying`], but only if `unchanged` (called after the archive is encoded, just
/// before `path` is replaced) returns true; otherwise nothing is written. Lets a caller
/// re-check that the file it read before the (slow) encoding was not changed meanwhile.
///
/// # Errors
/// See [`save`].
pub fn save_carrying_if(
    path: &Path,
    contents: &Contents,
    flattened: &RgbaImage,
    mut carry: Option<Carry>,
    unchanged: impl FnOnce() -> bool,
) -> Result<Replaced> {
    let bytes = encode_carrying(contents, flattened, carry.as_mut())?;
    if !unchanged() {
        let back = match carry {
            Some(c) if !contents.document.unknown_objects.is_empty() => {
                let document = c.document;
                drop(c);
                let memory = Archive::new(Source::Memory(Cursor::new(bytes)))
                    .and_then(|a| Existing::new(a, None));
                match memory {
                    Ok(from) => Some(Box::new(Carry { from, document })),
                    Err(e) => {
                        tracing::warn!(error = %e, "cannot carry assets from the encoded save");
                        None
                    }
                }
            }
            _ => None,
        };
        return Ok(Replaced::Declined(back));
    }
    drop(carry);
    atomic::write_replace(path, |w| w.write_all(&bytes)).map_err(io_err(path))?;
    Ok(Replaced::Yes)
}

/// Saves `contents` as a new file `dir/stem.scln` (or `stem_2.scln`… if taken) and returns its
/// path.
///
/// # Errors
/// See [`write_to`]; on any error nothing is left behind.
pub fn save_new(
    dir: &Path,
    stem: &str,
    contents: &Contents,
    flattened: &RgbaImage,
) -> Result<PathBuf> {
    save_new_carrying(dir, stem, contents, flattened, None)
}

/// [`save_new`], carrying assets from `carry` (see [`Carry`]).
///
/// # Errors
/// See [`save_new`].
pub fn save_new_carrying(
    dir: &Path,
    stem: &str,
    contents: &Contents,
    flattened: &RgbaImage,
    mut carry: Option<Carry>,
) -> Result<PathBuf> {
    let bytes = encode_carrying(contents, flattened, carry.as_mut())?;
    drop(carry);
    atomic::write_new(dir, stem, EXTENSION, |w| w.write_all(&bytes)).map_err(io_err(dir))
}

/// An open archive whose entry count and names have been checked.
struct Archive<R> {
    zip: ZipArchive<R>,
    /// Bytes this archive may still decompress; see [`MAX_TOTAL_BYTES`].
    budget: u64,
}

/// True when an entry name is a plain relative path: no drive, root, `..` or backslash.
fn is_safe_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('/')
        && !name.contains('\\')
        && !name.contains(':')
        && !name.contains('\0')
        && name.split('/').all(|c| c != "..")
}

impl<R: Read + Seek> Archive<R> {
    fn new(reader: R) -> Result<Self> {
        let zip = ZipArchive::new(reader)?;
        if zip.len() > MAX_ENTRIES {
            return Err(FormatError::TooManyEntries(zip.len()));
        }
        for name in zip.file_names() {
            let name = name?;
            if !is_safe_name(&name) {
                return Err(FormatError::UnsafeName(name.into_owned()));
            }
        }
        Ok(Self {
            zip,
            budget: MAX_TOTAL_BYTES,
        })
    }

    /// The bytes of entry `name`, or `None` if it is missing. Reads at most `limit` bytes,
    /// and no more than what is left of the archive's total budget, whatever size the archive
    /// claims.
    fn read(&mut self, name: &str, limit: u64) -> Result<Option<Vec<u8>>> {
        let entry = match self.zip.by_name(name) {
            Ok(e) => e,
            Err(zip::result::ZipError::FileNotFound) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let cap = limit.min(self.budget);
        let mut out = Vec::new();
        entry
            .take(cap + 1)
            .read_to_end(&mut out)
            .map_err(zip::result::ZipError::Io)?;
        let n = out.len() as u64;
        if n > limit {
            return Err(FormatError::TooLarge {
                name: name.to_owned(),
                limit,
            });
        }
        if n > self.budget {
            return Err(FormatError::TooLargeInTotal(MAX_TOTAL_BYTES));
        }
        self.budget -= n;
        Ok(Some(out))
    }

    fn require(&mut self, name: &str, limit: u64) -> Result<Vec<u8>> {
        self.read(name, limit)?
            .ok_or_else(|| FormatError::Missing(name.to_owned()))
    }

    fn manifest(&mut self) -> Result<Manifest> {
        let bytes = self.require(MANIFEST, MAX_JSON_BYTES)?;
        let m: Manifest = serde_json::from_slice(&bytes).map_err(|source| FormatError::Json {
            name: MANIFEST,
            source,
        })?;
        if m.format_version > FORMAT_VERSION {
            return Err(FormatError::UnsupportedVersion {
                found: m.format_version,
                supported: FORMAT_VERSION,
            });
        }
        Ok(m)
    }

    /// `document.json` with `metadata.json` merged in, validated, and its version (see
    /// [`document_version`]).
    fn document(&mut self) -> Result<(Document, String)> {
        let bytes = self.require(DOCUMENT, MAX_JSON_BYTES)?;
        let version = sha256_hex(&bytes);
        let text = std::str::from_utf8(&bytes).map_err(|e| FormatError::Json {
            name: DOCUMENT,
            source: serde_json::Error::io(io::Error::new(io::ErrorKind::InvalidData, e)),
        })?;
        let mut doc = Document::from_json(text)?;
        doc.metadata = self.metadata()?;
        doc.validate().map_err(sc_core::DocumentError::from)?;
        Ok((doc, version))
    }

    fn summary(&mut self) -> Result<Summary> {
        let manifest = self.manifest()?;
        let (document, version) = self.document()?;
        Ok(Summary {
            manifest,
            document,
            version,
        })
    }

    /// See [`Fingerprint`].
    fn fingerprint(&mut self) -> Result<Fingerprint> {
        #[derive(Deserialize)]
        struct IdOnly {
            #[serde(default)]
            id: Option<DocumentId>,
        }
        let doc = self.require(DOCUMENT, MAX_JSON_BYTES)?;
        let meta = self.require(METADATA, MAX_JSON_BYTES)?;
        let id = serde_json::from_slice::<IdOnly>(&doc)
            .map_err(|source| FormatError::Json {
                name: DOCUMENT,
                source,
            })?
            .id;
        let mut h = Sha256::new();
        for part in [&doc, &meta] {
            h.update((part.len() as u64).to_le_bytes());
            h.update(part);
        }
        Ok(Fingerprint {
            id,
            hash: h.finalize().to_vec(),
        })
    }

    fn metadata(&mut self) -> Result<Metadata> {
        let bytes = self.require(METADATA, MAX_JSON_BYTES)?;
        serde_json::from_slice(&bytes).map_err(|source| FormatError::Json {
            name: METADATA,
            source,
        })
    }
}

fn open(path: &Path) -> Result<Archive<BufReader<File>>> {
    let file = File::open(path).map_err(io_err(path))?;
    Archive::new(BufReader::new(file))
}

/// How a PNG entry's size must relate to the document's canvas.
#[derive(Debug, Clone, Copy)]
enum Fit {
    /// Exactly the canvas (`base.png`).
    Exact((u32, u32)),
    /// No larger than the canvas on either side (`flattened.png`, which may be cropped).
    Within((u32, u32)),
}

/// Decodes a PNG entry with dimension and allocation limits. Its header is read first and
/// checked before any pixels are decoded: the size against `fit`, and the colour type, which
/// must be 8-bit RGBA (as this app writes; a palette with transparency decodes to it too).
/// Anything else is rejected, so no conversion copy is ever made, and the decoder may allocate
/// only what the declared size needs as 8-bit RGBA, plus [`DECODE_SLACK`] for the `png`
/// crate's own buffers from the start (see [`png_decoder`]): neither a crafted header nor a
/// compressed chunk can make it allocate more than a genuine image of that size would.
fn decode_png(name: &str, bytes: &[u8], fit: Fit) -> Result<RgbaImage> {
    use image::ImageDecoder as _;
    let err = |source| FormatError::Image {
        name: name.to_owned(),
        source,
    };
    let mut decoder = png_decoder(name, bytes)?;
    let mut limits = size_limits();
    let (w, h) = decoder.dimensions();
    let fits = match fit {
        Fit::Exact(c) => (w, h) == c,
        Fit::Within(c) => w <= c.0 && h <= c.1,
    };
    if !fits {
        let (Fit::Exact(expected) | Fit::Within(expected)) = fit;
        return Err(FormatError::SizeMismatch {
            found: (w, h),
            expected,
        });
    }
    let color = decoder.color_type();
    if color != image::ColorType::Rgba8 {
        return Err(FormatError::NotRgba8 {
            name: name.to_owned(),
            found: color,
        });
    }
    let rgba = u64::from(w) * u64::from(h) * 4;
    limits.max_alloc = Some(rgba.saturating_add(DECODE_SLACK).min(MAX_DECODE_ALLOC));
    // The output buffer is reserved against the limit here (as `ImageReader::decode` does);
    // the decoder gets what is left for its own buffers.
    limits.reserve(decoder.total_bytes()).map_err(err)?;
    decoder.set_limits(limits).map_err(err)?;
    // Already 8-bit RGBA: `into_rgba8` moves the buffer, it does not convert.
    Ok(image::DynamicImage::from_decoder(decoder)
        .map_err(err)?
        .into_rgba8())
}

/// The dimension limits every PNG is read with.
fn size_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_SIDE);
    limits.max_image_height = Some(MAX_IMAGE_SIDE);
    limits
}

/// A PNG decoder that has read the header and the chunks before the pixels (an ICC profile is
/// inflated here), with at most [`DECODE_SLACK`] for the `png` crate's own buffers.
fn png_decoder<'a>(name: &str, bytes: &'a [u8]) -> Result<impl image::ImageDecoder + 'a> {
    let mut limits = size_limits();
    // The `png` crate takes its allocation limit from these, once, at construction.
    limits.max_alloc = Some(DECODE_SLACK);
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::Png);
    reader.limits(limits);
    reader.into_decoder().map_err(|source| FormatError::Image {
        name: name.to_owned(),
        source,
    })
}

/// Reads a whole archive from `reader`: document, metadata, base image and assets.
///
/// # Errors
/// When the archive is corrupt, a required part is missing, the version is newer than this
/// build supports, an entry is over its size limit, or the parts disagree.
pub fn read_from<R: Read + Seek>(reader: R) -> Result<Contents> {
    Ok(read_archive(Archive::new(reader)?)?.0)
}

fn read_archive<R: Read + Seek>(mut a: Archive<R>) -> Result<(Contents, String)> {
    a.manifest()?;
    let (document, version) = a.document()?;
    let base_png = a.require(BASE, MAX_IMAGE_BYTES)?;
    let canvas = (document.canvas.width, document.canvas.height);
    let base = decode_png(BASE, &base_png, Fit::Exact(canvas))?;
    let mut assets = BTreeMap::new();
    for hash in referenced_assets(&document) {
        if !is_hash(hash) {
            return Err(FormatError::BadAsset(hash.to_owned()));
        }
        let name = asset_name(hash);
        let bytes = a.require(&name, MAX_ASSET_BYTES)?;
        if sha256_hex(&bytes) != hash {
            return Err(FormatError::BadAsset(hash.to_owned()));
        }
        assets.insert(hash.to_owned(), bytes.into());
    }
    // Objects of unknown types may refer to any asset; keep them all to write back on save
    // (see `write_to`), within the same limits. They are read last, so the parts this build
    // needs always come first out of the archive's budget, and one that is unreadable, over
    // a limit or does not match its hash is skipped with a warning rather than making the whole
    // document unreadable. A save into (or beside) the same document's file copies the skipped
    // ones over raw (see `Carry`); these in-memory copies are what survives when that file has
    // gone.
    if !document.unknown_objects.is_empty() {
        let names: Vec<String> = a
            .zip
            .file_names()
            // Names were checked when the archive was opened.
            .filter_map(|n| n.ok().map(std::borrow::Cow::into_owned))
            .filter(|n| asset_hash(n).is_some_and(|h| !assets.contains_key(h)))
            .collect();
        for name in names {
            let hash = asset_hash(&name).expect("filtered above");
            match a.require(&name, MAX_ASSET_BYTES) {
                Ok(bytes) if sha256_hex(&bytes) == hash => {
                    assets.insert(hash.to_owned(), bytes.into());
                }
                Ok(_) => {
                    tracing::warn!(asset = %name, "skipping an unreferenced asset that does not match its hash");
                }
                Err(e) => {
                    tracing::warn!(asset = %name, error = %e, "skipping an unreadable unreferenced asset");
                }
            }
        }
    }
    Ok((
        Contents {
            document,
            base: Arc::new(base),
            base_png: base_png.into(),
            assets,
        },
        version,
    ))
}

/// Reads the `.scln` file at `path`; see [`read_from`].
///
/// # Errors
/// See [`read_from`].
pub fn read(path: &Path) -> Result<Contents> {
    Ok(read_versioned(path)?.0)
}

/// [`read`], with the version of the document read (see [`document_version`]), taken from
/// the same bytes.
///
/// # Errors
/// See [`read_from`].
pub fn read_versioned(path: &Path) -> Result<(Contents, String)> {
    read_archive(open(path)?)
}

/// The version of a document's annotations: the SHA-256 of its `document.json`, as stored. It
/// changes whenever the annotations do, but not when the library rewrites `metadata.json`
/// (tags, favourite) or the file is moved, so a save can tell whether the annotations it
/// would replace are the ones it started from.
///
/// # Errors
/// When the document is invalid; see [`Document::to_json`].
pub fn document_version(document: &Document) -> Result<String> {
    Ok(sha256_hex(document.to_json()?.as_bytes()))
}

/// What the library indexes: everything but the pixels.
#[derive(Debug, Clone)]
pub struct Summary {
    pub manifest: Manifest,
    /// The document with its metadata; no bitmaps are decoded.
    pub document: Document,
    /// See [`document_version`].
    pub version: String,
}

/// Reads the manifest, document and metadata of `path`, without decoding any image.
///
/// # Errors
/// As [`read`], for those parts.
pub fn read_summary(path: &Path) -> Result<Summary> {
    open(path)?.summary()
}

/// The bytes of `thumbnail.webp`, or `None` if the file has none.
///
/// # Errors
/// When the archive is unreadable, too new, or the entry is over its size limit.
pub fn read_thumbnail(path: &Path) -> Result<Option<Vec<u8>>> {
    let mut a = open(path)?;
    a.manifest()?;
    a.read(THUMBNAIL, MAX_THUMBNAIL_BYTES)
}

/// The current render (`flattened.png`), decoded, or `None` if the file has none or its size
/// does not fit the document's canvas (it is no larger: a crop only makes it smaller): it is a
/// cache, so callers render the document instead. The size is checked from the PNG header
/// before decoding, so a crafted file cannot claim a huge render in a small document.
///
/// # Errors
/// When the archive or document is unreadable, too new, or the entry is over its size limit
/// or invalid.
pub fn read_flattened(path: &Path) -> Result<Option<RgbaImage>> {
    let mut a = open(path)?;
    a.manifest()?;
    let canvas = a.document()?.0.canvas;
    let Some(bytes) = a.read(FLATTENED, MAX_IMAGE_BYTES)? else {
        return Ok(None);
    };
    match decode_png(
        FLATTENED,
        &bytes,
        Fit::Within((canvas.width, canvas.height)),
    ) {
        Ok(img) => Ok(Some(img)),
        Err(FormatError::SizeMismatch { found, expected }) => {
            tracing::warn!(path = %path.display(), ?found, ?expected, "flattened.png does not fit the canvas; rendering instead");
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

/// Rewrites only `metadata.json` of `path` (tags, favourite…), copying every other entry
/// unchanged, atomically. Returns the new metadata.
///
/// # Errors
/// When the archive is unreadable or invalid, or writing fails; the file is then unchanged.
pub fn update_metadata(path: &Path, change: impl FnOnce(&mut Metadata)) -> Result<Metadata> {
    let mut a = open(path)?;
    a.manifest()?;
    // Validate the whole document so a broken file is never rewritten as if it were fine.
    let mut meta = a.document()?.0.metadata;
    change(&mut meta);
    let meta_json = json(METADATA, &meta)?;
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let mut wrote_meta = false;
    for i in 0..a.zip.len() {
        let entry = a.zip.by_index_raw(i)?;
        if entry.name()? == METADATA {
            drop(entry);
            zip.start_file(
                METADATA,
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
            )?;
            zip.write_all(&meta_json)
                .map_err(zip::result::ZipError::Io)?;
            wrote_meta = true;
        } else {
            zip.raw_copy_file(entry)?;
        }
    }
    debug_assert!(wrote_meta, "document() requires metadata.json");
    let bytes = zip.finish()?.into_inner();
    atomic::write_replace(path, |w| w.write_all(&bytes)).map_err(io_err(path))?;
    Ok(meta)
}

#[cfg(test)]
mod tests;
