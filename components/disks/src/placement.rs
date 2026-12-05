//! Where a new, pasted or resized partition goes inside the space it may use
//! (GParted's "Free space preceding / New size / Free space following").
//! Pure byte arithmetic; the dialogs show it in MiB.

use tessel_disks_engine::model::MIB;
use tessel_disks_engine::ops::{align_down, align_up};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placement {
    /// The usable range `lo..hi`.
    pub lo: u64,
    pub hi: u64,
    pub start: u64,
    pub size: u64,
    pub min_size: u64,
    pub max_size: u64,
    /// The start may change (new partitions, and moves the file system allows).
    pub movable: bool,
    /// Initial bounds: unchanged values are kept to the byte (old partitions
    /// need not be MiB-aligned).
    pub original: (u64, u64),
}

impl Placement {
    pub fn new(lo: u64, hi: u64, start: u64, size: u64, min_size: u64, max_size: u64, movable: bool) -> Placement {
        let mut placement = Placement { lo, hi: hi.max(lo), start, size, min_size, max_size, movable, original: (start, size) };
        placement.normalize();
        placement.original = (placement.start, placement.size);
        placement
    }

    /// New partition filling `lo..hi`, MiB-aligned.
    pub fn fill(lo: u64, hi: u64, min_size: u64, max_size: u64) -> Placement {
        let start = align_up(lo).min(hi);
        let size = align_down(hi - start);
        let mut placement = Placement::new(lo, hi, start, size, min_size, max_size, true);
        placement.original = (u64::MAX, u64::MAX);
        placement
    }

    pub fn end(&self) -> u64 { self.start + self.size }

    pub fn before(&self) -> u64 { self.start - self.lo }

    pub fn after(&self) -> u64 { self.hi - self.end() }

    fn largest(&self) -> u64 { self.max_size.min(self.hi - if self.movable { self.lo } else { self.start }) }

    fn normalize(&mut self) {
        if !self.movable {
            self.start = self.start.clamp(self.lo, self.hi);
        }
        let largest = self.largest();
        self.size = self.size.min(largest).max(self.min_size.min(largest));
        if self.movable {
            self.start = self.start.clamp(self.lo, self.hi - self.size);
        }
    }

    /// Free space preceding, keeping the size where it fits (GParted).
    pub fn set_before(&mut self, before: u64) {
        if !self.movable {
            return;
        }
        let start = self.lo.saturating_add(before).min(self.hi);
        if start + self.size > self.hi {
            self.size = (self.hi - start).max(self.min_size);
        }
        self.start = start;
        self.normalize();
    }

    pub fn set_size(&mut self, size: u64) {
        self.size = size;
        if self.movable && self.start + size > self.hi {
            self.start = self.hi.saturating_sub(size);
        }
        self.normalize();
    }

    /// Free space following: moves the end, keeping the start where possible.
    pub fn set_after(&mut self, after: u64) {
        let end = self.hi.saturating_sub(after).max(self.lo);
        if end < self.start + self.min_size && self.movable {
            self.start = end.saturating_sub(self.min_size).max(self.lo);
        }
        self.size = end.saturating_sub(self.start);
        self.normalize();
    }

    /// Drag the left edge to `start`, keeping the end.
    pub fn drag_start(&mut self, start: u64) {
        if !self.movable {
            return;
        }
        let end = self.end();
        let start = start.clamp(self.lo, end.saturating_sub(self.min_size).max(self.lo));
        self.start = start;
        self.size = end - start;
        self.normalize();
    }

    /// Drag the right edge to `end`, keeping the start.
    pub fn drag_end(&mut self, end: u64) {
        self.size = end.clamp(self.start, self.hi) - self.start;
        self.normalize();
    }

    /// Move without resizing.
    pub fn move_to(&mut self, start: u64) {
        if self.movable {
            self.start = start;
            self.normalize();
        }
    }

    /// The bounds to queue: values the user changed are MiB-aligned (start up,
    /// size down) and kept inside `lo..hi`; unchanged ones are kept to the byte.
    pub fn result(&self) -> (u64, u64) {
        let start = if self.start == self.original.0 { self.start } else { align_up(self.start).min(self.hi) };
        let original_end = self.original.0.saturating_add(self.original.1);
        let end = (start + self.size).min(self.hi);
        let end = if end == original_end { end } else { align_down(end).max(start) };
        (start, end - start)
    }
}

/// Bytes to whole MiB for the spin buttons (rounded to nearest).
pub fn to_mib(bytes: u64) -> f64 { ((bytes + MIB / 2) / MIB) as f64 }

pub fn from_mib(mib: f64) -> u64 { (mib.max(0.0) as u64).saturating_mul(MIB) }
