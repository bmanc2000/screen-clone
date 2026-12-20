//! Reading `.scln` archives through hard limits: the archive, image decoding and the read entry points.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufReader, Cursor, Read, Seek, Write};
use std::path::Path;
use std::sync::Arc;

use image::RgbaImage;
use sc_core::{Document, DocumentId, Metadata, ObjectKind};
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use super::existing::Fingerprint;
use super::{
    BASE, Contents, DECODE_SLACK, DOCUMENT, FLATTENED, FORMAT_VERSION, MANIFEST, MAX_ASSET_BYTES,
    MAX_DECODE_ALLOC, MAX_ENTRIES, MAX_IMAGE_BYTES, MAX_IMAGE_SIDE, MAX_JSON_BYTES,
    MAX_THUMBNAIL_BYTES, MAX_TOTAL_BYTES, METADATA, Manifest, THUMBNAIL, asset_hash, asset_name,
    atomic, io_err, is_hash, json, referenced_assets, sha256_hex,
};
use super::{FormatError, Result};

/// An open archive whose entry count and names have been checked.
pub(super) struct Archive<R> {
    pub(super) zip: ZipArchive<R>,
    /// Bytes this archive may still decompress; see [`MAX_TOTAL_BYTES`].
    pub(super) budget: u64,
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
    pub(super) fn new(reader: R) -> Result<Self> {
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

    pub(super) fn manifest(&mut self) -> Result<Manifest> {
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
    pub(super) fn document(&mut self) -> Result<(Document, String)> {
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

    /// True when the stored renders can be used: written by a current renderer, or the
    /// document holds only object kinds the older renderer drew exactly as this one does
    /// (arrow, line, shape, text) and has no unknown objects, effects or output scale.
    /// It is an allowlist on purpose: the pre-M4 renderer drew callouts, steps, pens and
    /// images as placeholder boxes and blended highlights differently, so anything not
    /// listed is rendered again.
    pub(super) fn renders_trusted(&mut self) -> Result<bool> {
        if self.manifest()?.renders_are_current() {
            return Ok(true);
        }
        let doc = self.document()?.0;
        Ok(doc.unknown_objects.is_empty()
            && doc.effects.is_none()
            && doc.scale.is_none()
            && doc.objects.iter().all(|o| {
                matches!(
                    o.kind,
                    ObjectKind::Arrow { .. }
                        | ObjectKind::Line { .. }
                        | ObjectKind::Shape { .. }
                        | ObjectKind::Text { .. }
                )
            }))
    }

    pub(super) fn summary(&mut self) -> Result<Summary> {
        let manifest = self.manifest()?;
        let (document, version) = self.document()?;
        Ok(Summary {
            manifest,
            document,
            version,
        })
    }

    /// See [`Fingerprint`].
    pub(super) fn fingerprint(&mut self) -> Result<Fingerprint> {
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

pub(super) fn open(path: &Path) -> Result<Archive<BufReader<File>>> {
    let file = File::open(path).map_err(io_err(path))?;
    Archive::new(BufReader::new(file))
}

/// How a PNG entry's size must relate to the document's canvas.
#[derive(Debug, Clone, Copy)]
pub(super) enum Fit {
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
pub(super) fn decode_png(name: &str, bytes: &[u8], fit: Fit) -> Result<RgbaImage> {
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
pub(super) fn png_decoder<'a>(
    name: &str,
    bytes: &'a [u8],
) -> Result<impl image::ImageDecoder + 'a> {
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

pub(super) fn read_archive<R: Read + Seek>(mut a: Archive<R>) -> Result<(Contents, String)> {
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

/// The bytes of `thumbnail.webp`, or `None` if the file has none or it was written by an older
/// renderer than this build's and its document uses something that renderer drew differently (see
/// [`Manifest::renders_are_current`]); callers render again.
///
/// # Errors
/// When the archive is unreadable, too new, or the entry is over its size limit.
pub fn read_thumbnail(path: &Path) -> Result<Option<Vec<u8>>> {
    let mut a = open(path)?;
    if !a.renders_trusted()? {
        return Ok(None);
    }
    a.read(THUMBNAIL, MAX_THUMBNAIL_BYTES)
}

/// The current render (`flattened.png`), decoded, or `None` if the file has none, it was written
/// by an older renderer than this build's (see [`Manifest::renders_are_current`]), or its size
/// does not fit what the document renders to (the canvas, or the document's output size when
/// its image size or effects make that larger, both range-checked in `sc-core`): it is a
/// cache, so callers render the document instead. The size is checked from the PNG header
/// before decoding, so a crafted file cannot claim a huge render in a small document.
///
/// # Errors
/// When the archive or document is unreadable, too new, or the entry is over its size limit
/// or invalid.
pub fn read_flattened(path: &Path) -> Result<Option<RgbaImage>> {
    let mut a = open(path)?;
    if !a.renders_trusted()? {
        return Ok(None);
    }
    let doc = a.document()?.0;
    let (canvas, out) = (doc.canvas, doc.output_size());
    let Some(bytes) = a.read(FLATTENED, MAX_IMAGE_BYTES)? else {
        return Ok(None);
    };
    match decode_png(
        FLATTENED,
        &bytes,
        Fit::Within((canvas.width.max(out.width), canvas.height.max(out.height))),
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
