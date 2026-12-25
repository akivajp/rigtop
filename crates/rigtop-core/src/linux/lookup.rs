//! Lookups that may hang (a program waiting for a daemon or a driver that
//! does not answer), run on a thread so that they never hold up a sample
//! for longer than a moment.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::thread;
use std::time::Duration;

/// How long a sample waits for a lookup.
pub(crate) const LOOKUP_WAIT: Duration = Duration::from_secs(2);

/// One lookup, run again and again but never twice at the same time.
#[derive(Debug)]
pub(crate) struct Lookup<T> {
    /// A run that took longer than its wait; no other starts until it ends.
    pending: Option<Receiver<T>>,
}

impl<T> Default for Lookup<T> {
    fn default() -> Self {
        Self { pending: None }
    }
}

impl<T: Send + 'static> Lookup<T> {
    /// Runs `find` on a thread and waits up to `wait` for what it finds;
    /// `None` while it is still running (what was known before stays in use).
    /// If an earlier run has not ended, `find` is not run: this returns what
    /// the earlier one found, once it has.
    pub fn run(&mut self, wait: Duration, find: impl FnOnce() -> T + Send + 'static) -> Option<T> {
        let result = match &self.pending {
            Some(running) => match running.try_recv() {
                Ok(found) => Ok(found),
                Err(TryRecvError::Empty) => Err(RecvTimeoutError::Timeout),
                Err(TryRecvError::Disconnected) => Err(RecvTimeoutError::Disconnected),
            },
            None => {
                let (tx, rx) = mpsc::channel();
                thread::spawn(move || {
                    let _ = tx.send(find());
                });
                self.pending.insert(rx).recv_timeout(wait)
            }
        };
        if !matches!(result, Err(RecvTimeoutError::Timeout)) {
            self.pending = None;
        }
        result.ok()
    }
}
