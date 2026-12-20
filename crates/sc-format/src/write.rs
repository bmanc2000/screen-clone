//! Writing `.scln` archives: encoding, carrying assets of unknown objects, and saving.

use std::io::{Cursor, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use image::RgbaImage;
use sc_core::{Document, DocumentId};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use super::existing::{Existing, Source};
use super::read::Archive;
use super::{
    BASE, Contents, DOCUMENT, EXTENSION, FLATTENED, FORMAT_VERSION, MANIFEST, MAX_ASSET_BYTES,
    MAX_CARRY_BYTES, MAX_ENTRIES, METADATA, Manifest, RENDERER_LEVEL, THUMBNAIL, asset_hash,
    asset_name, atomic, encode_png, io_err, is_hash, json, referenced_assets, sha256_hex,
    thumbnail,
};
use super::{FormatError, Result};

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
pub(super) fn write_archive<W: Write + Seek>(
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
        renderer: RENDERER_LEVEL,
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
