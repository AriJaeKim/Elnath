//! Holds prefetch workers where a test wants them.
use std::{
    sync::{Condvar, Mutex},
    thread,
    time::{Duration, Instant},
};

/// For worker threads on a busy machine. Never a measure of speed.
pub const PATIENCE: Duration = Duration::from_secs(120);

/// Holds every worker that calls `pass` until it is opened.
#[derive(Default)]
pub struct Gate(Mutex<bool>, Condvar);

impl Gate {
    pub fn pass(&self) {
        let open = self.0.lock().unwrap();
        drop(self.1.wait_while(open, |open| !*open).unwrap());
    }
    pub fn open(&self) {
        *self.0.lock().unwrap() = true;
        self.1.notify_all();
    }
}

/// Real time passes here, unlike in the frames of a test server.
pub fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < PATIENCE, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(1));
    }
}
