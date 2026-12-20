//! An existing `.scln` kept open for a save, and the fingerprint that tells whether it changed.

use std::fs::File;
use std::io::{self, BufReader, Cursor, Read, Seek};
use std::path::Path;

use sc_core::DocumentId;

use super::Result;
use super::io_err;
use super::read::{Archive, Summary, open};

/// An existing `.scln`, opened before a save replaces it or saves beside it: what it holds
/// (read once, from the open file), and the open archive, so that entries this build does not
/// read can be carried into the save from the very file that was checked (see [`Carry`]).
pub struct Existing {
    pub(super) archive: Archive<Source>,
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
pub(super) enum Source {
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
    pub(super) fn new(archive: Archive<Source>, file: Option<File>) -> Result<Self> {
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
    pub(super) fn unchanged(&mut self) -> bool {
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
    pub(super) hash: Vec<u8>,
}

/// Reads the [`Fingerprint`] of the `.scln` at `path`.
///
/// # Errors
/// When the archive or those entries cannot be read.
pub fn fingerprint(path: &Path) -> Result<Fingerprint> {
    open(path)?.fingerprint()
}
