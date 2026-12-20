//! Keeps the index current while files are added, changed, renamed or deleted outside the app.
//!
//! File system events arrive in bursts (a save is a create, several writes and a rename), so
//! the paths they name are collected until no event has arrived for the debounce interval, and
//! each path is then re-read once.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

use notify::{RecursiveMode, Watcher as _};

use crate::{Library, Result};

/// The default quiet time before a burst of events is applied.
pub const DEBOUNCE: Duration = Duration::from_millis(300);
/// A batch is applied after this long even if events keep coming.
const MAX_BATCH_AGE: Duration = Duration::from_secs(2);
/// More distinct paths than this in one batch are handled by a full sync instead.
const MAX_BATCH_PATHS: usize = 256;

/// A running watcher. Dropping it stops watching.
#[derive(Debug)]
pub struct Watcher {
    _inner: notify::RecommendedWatcher,
}

/// Watches the library folder (and its trash) and applies changes to the index after
/// `debounce` of quiet. `on_change` runs on the watcher's thread after each batch that changed
/// the index.
///
/// # Errors
/// When the folder cannot be watched.
pub fn watch(
    library: Arc<Library>,
    debounce: Duration,
    on_change: impl Fn() + Send + 'static,
) -> Result<Watcher> {
    let (tx, rx) = channel::<notify::Result<notify::Event>>();
    let mut inner = notify::recommended_watcher(move |e| {
        let _ = tx.send(e);
    })?;
    // Recursive, so the trash is covered even if it is deleted and created again; paths in
    // other subfolders are ignored by `Library::refresh_path`.
    inner.watch(library.root(), RecursiveMode::Recursive)?;
    let root = library.root().to_path_buf();
    std::thread::Builder::new()
        .name("library-watcher".into())
        .spawn(move || {
            // Ends when the watcher (which owns the sender) is dropped.
            while let Ok(first) = rx.recv() {
                let started = std::time::Instant::now();
                let mut batch = Batch::default();
                batch.add(first);
                // Wait for quiet, but never longer than MAX_BATCH_AGE in all.
                while let Some(left) = MAX_BATCH_AGE.checked_sub(started.elapsed()) {
                    match rx.recv_timeout(debounce.min(left)) {
                        Ok(e) => batch.add(e),
                        Err(RecvTimeoutError::Timeout) => break,
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
                match batch.apply(&library) {
                    Ok(true) => on_change(),
                    Ok(false) => {}
                    Err(e) => tracing::error!(error = %e, "updating the library index failed"),
                }
            }
        })
        .map_err(|source| crate::LibraryError::Io { path: root, source })?;
    Ok(Watcher { _inner: inner })
}

/// Paths named by a burst of events.
#[derive(Debug, Default)]
pub(crate) struct Batch {
    paths: BTreeSet<PathBuf>,
    rescan: bool,
}

impl Batch {
    pub(crate) fn add(&mut self, event: notify::Result<notify::Event>) {
        match event {
            Ok(e) => {
                self.rescan |= e.need_rescan();
                if !self.rescan {
                    self.paths.extend(e.paths);
                }
                if self.paths.len() > MAX_BATCH_PATHS {
                    // Too many to re-read one by one; a sync compares sizes and times instead.
                    self.rescan = true;
                    self.paths.clear();
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "file watcher error; rescanning the library");
                self.rescan = true;
            }
        }
    }

    fn apply(self, library: &Library) -> Result<bool> {
        // A folder event (the trash or the library folder itself moved or deleted) can stand
        // for many files, so it triggers a full sync.
        let folder = |p: &PathBuf| *p == library.root() || *p == library.trash_dir();
        if self.rescan || self.paths.iter().any(folder) {
            let r = library.sync()?;
            return Ok(r.indexed + r.removed > 0);
        }
        let mut changed = false;
        for p in &self.paths {
            changed |= library.refresh_path(p)?;
        }
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_batches_become_a_full_sync() {
        let mut b = Batch::default();
        for i in 0..=MAX_BATCH_PATHS {
            b.add(Ok(
                notify::Event::default().add_path(PathBuf::from(format!("{i}.scln")))
            ));
        }
        assert!(b.rescan);
        assert!(b.paths.is_empty(), "paths are not kept once a sync is due");
        let mut b = Batch::default();
        b.add(Ok(notify::Event::default().add_path("a.scln".into())));
        assert!(!b.rescan && b.paths.len() == 1);
    }
}
