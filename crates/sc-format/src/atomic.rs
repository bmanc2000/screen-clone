//! Atomic file writes: everything is written to a hidden temporary file in the target's folder
//! and then renamed into place, so a reader never sees a half-written file and a failed save
//! never destroys the old one.
//!
//! Explorer, antivirus scanners and sync clients briefly open new files, which makes a rename
//! fail with a sharing violation on Windows, so renames are retried with a short backoff.

use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Rename attempts per target, and the pause between them.
const RENAME_ATTEMPTS: u32 = 8;
const RENAME_BACKOFF: Duration = Duration::from_millis(50);
/// Reserved names to try for a new file before giving up.
const NAME_ATTEMPTS: u32 = 3;
/// Highest numeric suffix tried when picking a free name.
const MAX_SUFFIX: u32 = 10_000;

/// Creates and returns `dir/stem.ext`, or `dir/stem_2.ext`, `_3`… when that name is taken. The
/// name is reserved with `create_new`, so two saves in the same second never pick the same
/// one; the reserved file stays empty until the finished file is renamed over it.
///
/// # Errors
/// When the folder cannot be written or no free name is found.
pub fn reserve_path(dir: &Path, stem: &str, ext: &str) -> io::Result<PathBuf> {
    for n in 1..=MAX_SUFFIX {
        let name = if n == 1 {
            format!("{stem}.{ext}")
        } else {
            format!("{stem}_{n}.{ext}")
        };
        let path = dir.join(name);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(_) => return Ok(path),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(with_path(e, "creating", &path)),
        }
    }
    Err(io::Error::other(format!(
        "no free file name for {stem}.{ext} in {}",
        dir.display()
    )))
}

/// True for the names [`create_temp`] makes, so folder scanners can skip them.
pub fn is_temp_name(name: &str) -> bool {
    name.starts_with('.')
        && Path::new(name)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("part"))
}

/// True only for names exactly of [`create_temp`]'s form, `.<stem>.<pid>-<n>.<ext>.part`, so
/// a clean-up of stale temporary files never touches anything else.
pub fn is_own_temp_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix('.').and_then(|r| r.strip_suffix(".part")) else {
        return false;
    };
    // Drop `.<ext>`, then expect `<stem>.<pid>-<n>`.
    let Some((rest, ext)) = rest.rsplit_once('.') else {
        return false;
    };
    let Some((stem, counter)) = rest.rsplit_once('.') else {
        return false;
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    !ext.is_empty()
        && !stem.is_empty()
        && counter
            .split_once('-')
            .is_some_and(|(pid, n)| digits(pid) && digits(n))
}

/// A new temporary file in `dir` with a name no other save is using:
/// `.<stem>.<pid>-<n>.<ext>.part`. It is marked hidden on Windows (a leading dot alone does not
/// hide files there).
///
/// # Errors
/// When the file cannot be created.
pub fn create_temp(dir: &Path, stem: &str, ext: &str) -> io::Result<(PathBuf, File)> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    loop {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!(".{stem}.{}-{n}.{ext}.part", std::process::id()));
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
            Err(e) => return Err(with_path(e, "creating", &path)),
        }
    }
}

/// Renames `from` over `to`, retrying while another process briefly holds `to` open.
///
/// # Errors
/// The last rename error once every attempt has failed.
pub fn rename_with_retry(from: &Path, to: &Path) -> io::Result<()> {
    let mut attempt = 1;
    loop {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if attempt < RENAME_ATTEMPTS && is_transient(&e) => {
                tracing::debug!(attempt, path = %to.display(), error = %e, "rename failed; retrying");
                std::thread::sleep(RENAME_BACKOFF);
                attempt += 1;
            }
            Err(e) => return Err(with_path(e, "moving into place", to)),
        }
    }
}

/// Errors another process can cause by holding a file open for a moment.
fn is_transient(e: &io::Error) -> bool {
    // ERROR_ACCESS_DENIED (5), ERROR_SHARING_VIOLATION (32), ERROR_LOCK_VIOLATION (33).
    e.kind() == io::ErrorKind::PermissionDenied || matches!(e.raw_os_error(), Some(5 | 32 | 33))
}

#[allow(clippy::needless_pass_by_value)] // used as `map_err(|e| with_path(e, …))`
fn with_path(e: io::Error, what: &str, path: &Path) -> io::Error {
    io::Error::new(e.kind(), format!("{what} {}: {e}", path.display()))
}

/// Writes a temporary file in `dir` with `write`, flushed and synced to disk. The temporary
/// file is removed on failure.
fn write_temp(
    dir: &Path,
    stem: &str,
    ext: &str,
    write: impl FnOnce(&mut BufWriter<File>) -> io::Result<()>,
) -> io::Result<PathBuf> {
    let (tmp, file) = create_temp(dir, stem, ext)?;
    let result = (|| {
        let mut w = BufWriter::new(file);
        write(&mut w)?;
        w.flush()?;
        w.into_inner()
            .map_err(io::IntoInnerError::into_error)?
            .sync_all()
    })();
    match result {
        Ok(()) => Ok(tmp),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(with_path(e, "writing", &tmp))
        }
    }
}

/// Writes a new file `dir/stem.ext` (or `stem_2.ext`… if taken) and returns its path. The name
/// is reserved first; if the reservation stays locked, the next free name is used instead.
/// On failure nothing is left behind.
///
/// # Errors
/// When `write` fails or the file cannot be moved into place.
pub fn write_new(
    dir: &Path,
    stem: &str,
    ext: &str,
    write: impl FnOnce(&mut BufWriter<File>) -> io::Result<()>,
) -> io::Result<PathBuf> {
    let mut reserved = reserve_path(dir, stem, ext)?;
    let tmp = match write_temp(dir, stem, ext, write) {
        Ok(t) => t,
        Err(e) => {
            let _ = std::fs::remove_file(&reserved);
            return Err(e);
        }
    };
    let mut last_err = None;
    for name_attempt in 1..=NAME_ATTEMPTS {
        match rename_with_retry(&tmp, &reserved) {
            Ok(()) => return Ok(reserved),
            Err(e) => last_err = Some(e),
        }
        if name_attempt == NAME_ATTEMPTS {
            break;
        }
        // Reserve the next name while the stuck one still exists, so it is skipped, then drop
        // the stuck reservation if we can.
        let next = match reserve_path(dir, stem, ext) {
            Ok(p) => p,
            Err(e) => {
                last_err = Some(e);
                break;
            }
        };
        if let Err(e) = std::fs::remove_file(&reserved) {
            tracing::warn!(path = %reserved.display(), error = %e, "could not remove a locked placeholder");
        }
        reserved = next;
    }
    let _ = std::fs::remove_file(&tmp);
    let _ = std::fs::remove_file(&reserved);
    Err(last_err.unwrap_or_else(|| io::Error::other("rename failed")))
}

/// Replaces (or creates) `path` with what `write` produces, atomically.
///
/// # Errors
/// When `write` fails or the file cannot be moved into place; `path` is then unchanged.
pub fn write_replace(
    path: &Path,
    write: impl FnOnce(&mut BufWriter<File>) -> io::Result<()>,
) -> io::Result<()> {
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    };
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("tmp");
    let tmp = write_temp(dir, stem, ext, write)?;
    rename_with_retry(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count(dir: &Path) -> usize {
        std::fs::read_dir(dir).unwrap().count()
    }

    #[test]
    fn new_files_get_suffixes_and_leave_no_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let a = write_new(dir.path(), "x", "bin", |w| w.write_all(b"a")).unwrap();
        let b = write_new(dir.path(), "x", "bin", |w| w.write_all(b"b")).unwrap();
        assert_eq!(a.file_name().unwrap(), "x.bin");
        assert_eq!(b.file_name().unwrap(), "x_2.bin");
        assert_eq!(std::fs::read(&b).unwrap(), b"b");
        assert_eq!(count(dir.path()), 2);
    }

    #[test]
    fn concurrent_new_files_get_distinct_names() {
        let dir = tempfile::tempdir().unwrap();
        let paths: Vec<PathBuf> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..8)
                .map(|i: u8| {
                    let d = dir.path();
                    s.spawn(move || write_new(d, "same", "bin", |w| w.write_all(&[i])).unwrap())
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        let unique: std::collections::HashSet<_> = paths.iter().collect();
        assert_eq!(unique.len(), 8);
        assert_eq!(count(dir.path()), 8);
    }

    #[test]
    fn failed_writes_leave_nothing_and_keep_the_old_file() {
        let dir = tempfile::tempdir().unwrap();
        assert!(write_new(dir.path(), "x", "bin", |_| Err(io::Error::other("boom"))).is_err());
        assert_eq!(count(dir.path()), 0);
        let path = dir.path().join("keep.bin");
        write_replace(&path, |w| w.write_all(b"old")).unwrap();
        assert!(write_replace(&path, |_| Err(io::Error::other("boom"))).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
        write_replace(&path, |w| w.write_all(b"new")).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_eq!(count(dir.path()), 1);
    }

    #[test]
    fn temp_names_are_recognised() {
        let dir = tempfile::tempdir().unwrap();
        let (p, _f) = create_temp(dir.path(), "a", "scln").unwrap();
        let name = p.file_name().unwrap().to_str().unwrap();
        assert!(is_temp_name(name) && is_own_temp_name(name), "{name}");
        assert!(!is_temp_name("a.scln"));
        for other in [
            ".x.part",
            ".a.b.part",
            ".a.1-x.png.part",
            "a.1-2.png.part",
            ".a.1-2.part",
        ] {
            assert!(!is_own_temp_name(other), "{other}");
        }
        assert!(is_own_temp_name(".2026-12-19_10-00-00.123-4.scln.part"));
    }

    /// A target held open without delete sharing (as an indexer might) cannot be replaced
    /// while it is held; the rename retries and succeeds once it is released.
    #[cfg(windows)]
    #[test]
    fn replace_retries_while_the_target_is_briefly_locked() {
        use std::os::windows::fs::OpenOptionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("locked.bin");
        std::fs::write(&path, b"old").unwrap();
        let lock = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(120));
            drop(lock);
        });
        write_replace(&path, |w| w.write_all(b"new")).unwrap();
        releaser.join().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
    }
}
