//! Saves the app must not lose while they wait to be written.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::Path;

#[cfg(doc)]
use super::CaptureJob;
use super::Done;
use crate::editor::Export;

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
    pub(super) limit: u64,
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
pub(super) fn export_bytes(export: &Export) -> u64 {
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
