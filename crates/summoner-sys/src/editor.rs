//! The platform implementation is selected at the boundary.
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
pub use linux::*;
#[cfg(target_os = "macos")]
pub use macos::*;
#[cfg(windows)]
pub use windows::*;

/// What a hand did in one editor window: the window counts on its own thread, any thread reads. A platform whose windows
/// count nothing says so with `COUNTS_HANDS`.
#[derive(Debug, Default)]
#[repr(C)]
pub struct Hand {
    presses: AtomicU64,
    others: AtomicU64,
}

impl Hand {
    /// The mouse presses so far.
    pub fn presses(&self) -> u64 {
        self.presses.load(Ordering::SeqCst)
    }
    /// The wheel and key events so far.
    pub fn others(&self) -> u64 {
        self.others.load(Ordering::SeqCst)
    }
    /// Every event so far.
    pub fn events(&self) -> u64 {
        self.presses().wrapping_add(self.others())
    }
    /// One mouse press (a window that counts in Rust, and tests).
    pub fn press(&self) {
        self.presses.fetch_add(1, Ordering::SeqCst);
    }
    /// One wheel or key event (as [`Hand::press`]).
    pub fn other(&self) {
        self.others.fetch_add(1, Ordering::SeqCst);
    }
}
