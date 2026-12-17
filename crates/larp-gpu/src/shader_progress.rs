//! What the shader cache is doing, for a worker that polls it every few
//! hundred milliseconds: a lock-free snapshot of the stage in flight and of
//! the translations seen so far. Nothing here blocks or allocates: every
//! update is one atomic store or fetch-add (`Relaxed`), so reporting never
//! slows a translation.
//!
//! A [`Translation`] is the guard of one cache lookup (a hit or a miss): it
//! is begun by [`begin`], moved through the [`Stage`]s by the caller, and
//! ended by [`Translation::finish`] or [`Translation::fail`]. Dropped
//! unfinished (an error return, a panic), it counts as a failure, so
//! `active` always returns to zero.
//!
//! Only real events are reported: a stage is one the caller entered, and the
//! counters are what actually happened, never a guess at a percentage. With
//! several translations at once, `stage` is the latest one reported; the
//! counters add all of them up.

use std::cell::Cell;
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::time::Instant;

/// The step of a cache lookup now reported.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Stage {
    /// Nothing in flight.
    #[default]
    Idle,
    /// Looking the container up in the cache.
    Lookup,
    /// Translating the container.
    Translation,
    /// Encoding the translation into a cache entry.
    Encode,
    /// Writing the entry to the cache.
    Store,
}

impl Stage {
    /// The stage a stored code names; an unknown code (a newer build's) is
    /// [`Stage::Idle`].
    #[cfg_attr(not(test), allow(dead_code))]
    fn from_code(code: u8) -> Self {
        match code {
            x if x == Self::Lookup as u8 => Self::Lookup,
            x if x == Self::Translation as u8 => Self::Translation,
            x if x == Self::Encode as u8 => Self::Encode,
            x if x == Self::Store as u8 => Self::Store,
            _ => Self::Idle,
        }
    }
}

/// One reading of the shader cache's progress.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Snapshot {
    /// The latest stage reported, [`Stage::Idle`] when nothing is active.
    pub stage: Stage,
    /// Lookups begun and not yet finished (or failed).
    pub active: u32,
    /// Lookups finished successfully, cache hits included.
    pub completed: u64,
    /// Lookups served from the cache.
    pub cache_hits: u64,
    /// Lookups that missed the cache (they translate, or wait for the
    /// translation of the same key).
    pub cache_misses: u64,
    /// Lookups ended in failure: an error, a panic or an unfinished guard.
    pub failures: u64,
    /// Container bytes looked up.
    pub bytes_in: u64,
    /// Entry bytes written to the cache.
    pub bytes_out: u64,
    /// Nanoseconds spent translating, added up over every translation.
    pub translate_nanos: u64,
}

static ACTIVE: AtomicU32 = AtomicU32::new(0);
static STAGE: AtomicU8 = AtomicU8::new(Stage::Idle as u8);
static COMPLETED: AtomicU64 = AtomicU64::new(0);
static CACHE_HITS: AtomicU64 = AtomicU64::new(0);
static CACHE_MISSES: AtomicU64 = AtomicU64::new(0);
static FAILURES: AtomicU64 = AtomicU64::new(0);
static BYTES_IN: AtomicU64 = AtomicU64::new(0);
static BYTES_OUT: AtomicU64 = AtomicU64::new(0);
static TRANSLATE_NANOS: AtomicU64 = AtomicU64::new(0);

/// A reading of the counters, taken without locking or waiting: cheap enough
/// for a UI worker to poll.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn snapshot() -> Snapshot {
    let active = ACTIVE.load(Ordering::Relaxed);
    Snapshot {
        stage: if active == 0 {
            Stage::Idle
        } else {
            Stage::from_code(STAGE.load(Ordering::Relaxed))
        },
        active,
        completed: COMPLETED.load(Ordering::Relaxed),
        cache_hits: CACHE_HITS.load(Ordering::Relaxed),
        cache_misses: CACHE_MISSES.load(Ordering::Relaxed),
        failures: FAILURES.load(Ordering::Relaxed),
        bytes_in: BYTES_IN.load(Ordering::Relaxed),
        bytes_out: BYTES_OUT.load(Ordering::Relaxed),
        translate_nanos: TRANSLATE_NANOS.load(Ordering::Relaxed),
    }
}

/// Begins the progress of one lookup of a container of `container_len`
/// bytes: one more active, its size in `bytes_in`.
pub(crate) fn begin(container_len: usize) -> Translation {
    ACTIVE.fetch_add(1, Ordering::Relaxed);
    BYTES_IN.fetch_add(container_len as u64, Ordering::Relaxed);
    Translation {
        translate_start: Cell::new(None),
        finished: false,
    }
}

/// The guard of one lookup's progress; see the module.
pub(crate) struct Translation {
    /// When the translation stage began, until it ends: its time is added to
    /// `translate_nanos` on leaving the stage or on finishing.
    translate_start: Cell<Option<Instant>>,
    /// Whether [`Translation::finish`] or [`Translation::fail`] ended it: a
    /// guard dropped without either counts as a failure.
    finished: bool,
}

impl Translation {
    /// Reports the step the lookup is in now.
    pub(crate) fn stage(&self, stage: Stage) {
        if stage == Stage::Translation {
            if self.translate_start.get().is_none() {
                self.translate_start.set(Some(Instant::now()));
            }
        } else {
            self.end_translation();
        }
        STAGE.store(stage as u8, Ordering::Relaxed);
    }

    /// Counts the lookup as served from the cache.
    pub(crate) fn cache_hit(&self) {
        CACHE_HITS.fetch_add(1, Ordering::Relaxed);
    }

    /// Counts the lookup as a miss of the cache.
    pub(crate) fn cache_miss(&self) {
        CACHE_MISSES.fetch_add(1, Ordering::Relaxed);
    }

    /// Counts `bytes` written to the cache.
    pub(crate) fn stored(&self, bytes: usize) {
        BYTES_OUT.fetch_add(bytes as u64, Ordering::Relaxed);
    }

    /// Ends the lookup successfully.
    pub(crate) fn finish(mut self) {
        self.end_translation();
        COMPLETED.fetch_add(1, Ordering::Relaxed);
        self.finished = true;
    }

    /// Ends the lookup in failure.
    pub(crate) fn fail(mut self) {
        self.end_translation();
        FAILURES.fetch_add(1, Ordering::Relaxed);
        self.finished = true;
    }

    /// Adds the translation stage's time, if it is running, to
    /// `translate_nanos`.
    fn end_translation(&self) {
        if let Some(start) = self.translate_start.take() {
            TRANSLATE_NANOS.fetch_add(start.elapsed().as_nanos() as u64, Ordering::Relaxed);
        }
    }
}

impl Drop for Translation {
    fn drop(&mut self) {
        self.end_translation();
        if !self.finished {
            FAILURES.fetch_add(1, Ordering::Relaxed);
        }
        // The last one out clears the stage: with nothing active there is
        // nothing in flight to report.
        if ACTIVE.fetch_sub(1, Ordering::Relaxed) == 1 {
            STAGE.store(Stage::Idle as u8, Ordering::Relaxed);
        }
    }
}
