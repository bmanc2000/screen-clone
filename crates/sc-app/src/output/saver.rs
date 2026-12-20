//! The output worker thread and the queue feeding it.

use std::sync::mpsc::{Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::{Done, Job, Worker};

/// The output worker thread and the queue feeding it.
#[derive(Debug)]
pub struct Saver {
    tx: Sender<Job>,
    handle: Option<JoinHandle<()>>,
}

/// Runs every job on one worker thread, in order. `on_done` receives the result of each.
///
/// # Panics
/// When the thread cannot be started.
pub fn spawn_saver(worker: Worker, on_done: impl Fn(Done) + Send + 'static) -> Saver {
    let (tx, rx) = channel::<Job>();
    let handle = std::thread::Builder::new()
        .name("capture-saver".into())
        .spawn(move || {
            for job in rx {
                if matches!(job, Job::Shutdown) {
                    break;
                }
                on_done(worker.run(job));
            }
        })
        .expect("spawning the capture saver thread");
    Saver {
        tx,
        handle: Some(handle),
    }
}

impl Saver {
    /// False once the worker thread has ended (it panicked, or [`Saver::finish`] ran).
    pub fn is_alive(&self) -> bool {
        self.handle.as_ref().is_some_and(|h| !h.is_finished())
    }

    /// Queues `job`. False when the worker has stopped.
    pub fn send(&self, job: Job) -> bool {
        self.handle.is_some() && self.tx.send(job).is_ok()
    }

    /// A sender for other threads (the Save as dialog).
    pub fn sender(&self) -> Sender<Job> {
        self.tx.clone()
    }

    /// Lets the worker finish every job queued so far, then stops it, waiting at most
    /// `timeout`. Returns false (and logs) if it did not finish in time. Jobs sent after this
    /// are dropped.
    pub fn finish(&mut self, timeout: Duration) -> bool {
        let Some(handle) = self.handle.take() else {
            return true;
        };
        if self.tx.send(Job::Shutdown).is_err() {
            return handle.is_finished();
        }
        let deadline = Instant::now() + timeout;
        while !handle.is_finished() {
            if Instant::now() >= deadline {
                tracing::error!("the output worker did not finish its queued jobs in time");
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = handle.join();
        true
    }
}
