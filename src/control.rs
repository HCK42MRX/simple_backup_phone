//! Cooperative pause/stop control shared between the UI and worker threads.
//!
//! Workers call [`JobControl::wait_until_ready`] at safe checkpoints. `adb`
//! calls use [`JobControl::is_stopped`] so a running transfer can be killed
//! promptly when the user presses Stop.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

#[derive(Debug)]
pub struct JobControl {
    paused: AtomicBool,
    stopped: AtomicBool,
    lock: Mutex<()>,
    cv: Condvar,
}

impl Default for JobControl {
    fn default() -> Self {
        Self::new()
    }
}

impl JobControl {
    pub fn new() -> Self {
        Self {
            paused: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            lock: Mutex::new(()),
            cv: Condvar::new(),
        }
    }

    pub fn pause(&self) {
        self.paused.store(true, Ordering::SeqCst);
    }

    pub fn resume(&self) {
        self.paused.store(false, Ordering::SeqCst);
        self.cv.notify_all();
    }

    pub fn request_stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.paused.store(false, Ordering::SeqCst);
        self.cv.notify_all();
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    /// Block while the job is paused. Returns `false` if the job was stopped.
    pub fn wait_until_ready(&self) -> bool {
        if self.is_stopped() {
            return false;
        }
        if !self.is_paused() {
            return true;
        }
        let mut guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        while self.is_paused() && !self.is_stopped() {
            let (next, _) = self
                .cv
                .wait_timeout(guard, Duration::from_millis(150))
                .unwrap_or_else(|e| e.into_inner());
            guard = next;
        }
        !self.is_stopped()
    }
}
