//! Reuse initialized file and inflate buffers (adapted from eyyun's
//! larpcity/larp #1544). Archive reads and decoded store hits use the same
//! slot. Both slots together retain at most the old store reader's allowance.

use larp_gpu::ram_pressure::RamLevel;
use std::cell::RefCell;
use std::collections::TryReserveError;
use std::ops::{Deref, DerefMut};

pub(super) const RETAIN_CAP: usize = 8 << 20;

#[inline]
pub(super) const fn effective_retain_cap(level: RamLevel) -> usize {
    level.scale_usize(RETAIN_CAP)
}

#[derive(Clone, Copy)]
enum Slot {
    Read,
    Intermediate,
}

thread_local! {
    static IDLE: RefCell<[Vec<u8>; 2]> = const { RefCell::new([Vec::new(), Vec::new()]) };
}

fn trim_idle(idle: &mut [Vec<u8>; 2], retain_cap: usize) {
    for buf in idle.iter_mut() {
        if buf.capacity() > retain_cap {
            *buf = Vec::new();
        }
    }
    if idle[0].capacity() + idle[1].capacity() > retain_cap {
        idle[Slot::Intermediate as usize] = Vec::new();
    }
}

pub(super) fn trim_current_thread(level: RamLevel) {
    let cap = effective_retain_cap(level);
    let _ = IDLE.try_with(|cell| {
        if let Ok(mut idle) = cell.try_borrow_mut() {
            trim_idle(&mut idle, cap);
        }
    });
}

/// A request owns its bytes until its last use, including on decoder replay.
/// The vector keeps its initialized high-water mark. Only the current prefix
/// is visible, and file reads must fill it completely before it can be used.
pub(super) struct Scratch {
    bytes: Vec<u8>,
    len: usize,
    slot: Slot,
}

impl Scratch {
    pub(super) fn read(len: usize) -> Result<Self, TryReserveError> {
        Self::take(Slot::Read, len)
    }

    pub(super) fn intermediate(len: usize) -> Result<Self, TryReserveError> {
        Self::take(Slot::Intermediate, len)
    }

    fn take(slot: Slot, len: usize) -> Result<Self, TryReserveError> {
        Self::take_with_cap(
            slot,
            len,
            effective_retain_cap(larp_gpu::ram_pressure::level()),
        )
    }

    fn take_with_cap(slot: Slot, len: usize, retain_cap: usize) -> Result<Self, TryReserveError> {
        let mut bytes = if retain_cap < RETAIN_CAP || (1..=retain_cap).contains(&len) {
            IDLE.with_borrow_mut(|idle| {
                trim_idle(idle, retain_cap);
                if !(1..=retain_cap).contains(&len) {
                    return Vec::new();
                }
                let index = slot as usize;
                if len + idle[1 - index].capacity() <= retain_cap {
                    std::mem::take(&mut idle[index])
                } else if matches!(slot, Slot::Read) && idle[Slot::Intermediate as usize].len() >= len {
                    // A previous two-stage decode may occupy the entire allowance.
                    // Let ordinary reads reuse that idle allocation. A live decode
                    // always owns its bytes and cannot be displaced here.
                    std::mem::take(&mut idle[Slot::Intermediate as usize])
                } else {
                    Vec::new()
                }
            })
        } else {
            Vec::new()
        };
        if bytes.len() < len {
            bytes.try_reserve_exact(len - bytes.len())?;
            bytes.resize(len, 0);
        }
        Ok(Self { bytes, len, slot })
    }

    pub(super) fn truncate(&mut self, len: usize) {
        self.len = self.len.min(len);
    }
}

impl Deref for Scratch {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

impl DerefMut for Scratch {
    fn deref_mut(&mut self) -> &mut [u8] {
        &mut self.bytes[..self.len]
    }
}

fn retain_in_idle(bytes: &mut Vec<u8>, slot: Slot, retain_cap: usize) {
    let cap = bytes.capacity();
    if retain_cap >= RETAIN_CAP && !(1..=retain_cap).contains(&cap) {
        return;
    }
    let _ = IDLE.try_with(|cell| {
        let Ok(mut idle) = cell.try_borrow_mut() else {
            return;
        };
        trim_idle(&mut idle, retain_cap);
        if !(1..=retain_cap).contains(&cap) {
            return;
        }
        let index = slot as usize;
        if cap > idle[index].capacity() && cap + idle[1 - index].capacity() <= retain_cap {
            idle[index] = std::mem::take(bytes);
        }
    });
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let retain_cap = effective_retain_cap(larp_gpu::ram_pressure::level());
        retain_in_idle(&mut self.bytes, self.slot, retain_cap);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simultaneous_stages_expose_only_their_prefix_and_reuse_initialized_bytes() {
        let mut source = Scratch::read(8192).unwrap();
        source.fill(0x2a);
        let mut packed = Scratch::intermediate(16384).unwrap();
        packed.fill(0x7a);
        packed.truncate(12);
        assert_eq!(&*packed, &[0x7a; 12]);
        assert_eq!(&*source, &[0x2a; 8192]);
        let addresses = (source.as_ptr(), packed.as_ptr());
        drop((source, packed));
        let source = Scratch::read(4).unwrap();
        let packed = Scratch::intermediate(512).unwrap();
        assert_eq!((source.as_ptr(), packed.as_ptr()), addresses);
        assert_eq!(&*source, &[0x2a; 4]);
        assert_eq!(&*packed, &[0x7a; 512]);
    }

    #[test]
    fn a_large_idle_intermediate_becomes_the_read_buffer() {
        let packed = Scratch::intermediate(RETAIN_CAP).unwrap();
        let at = packed.as_ptr();
        drop(packed);
        for _ in 0..3 {
            let source = Scratch::read(1 << 20).unwrap();
            assert_eq!(source.as_ptr(), at);
            assert_eq!(source.len(), 1 << 20);
        }
        IDLE.with_borrow(|idle| assert_eq!(idle.iter().map(Vec::capacity).sum::<usize>(), RETAIN_CAP));
    }

    #[test]
    fn two_stages_share_one_retention_limit_and_outliers_leave_warm_storage_intact() {
        let source = Scratch::read(RETAIN_CAP / 2).unwrap();
        let at = source.as_ptr();
        drop(source);
        drop(Scratch::intermediate(RETAIN_CAP / 2).unwrap());
        drop(Scratch::read(RETAIN_CAP / 2 + 1).unwrap());
        drop(Scratch::intermediate(RETAIN_CAP / 2 + 1).unwrap());
        drop(Scratch::read(RETAIN_CAP + 1).unwrap());
        IDLE.with_borrow(|idle| {
            assert!(idle.iter().map(Vec::capacity).sum::<usize>() <= RETAIN_CAP)
        });
        assert_eq!(Scratch::read(1).unwrap().as_ptr(), at);
    }

    #[test]
    fn trim_current_thread_scales_idle_buffers_across_moderate_high_and_critical() {
        let retained = || IDLE.with_borrow(|idle| (idle[0].capacity(), idle[1].capacity()));
        assert_eq!(effective_retain_cap(RamLevel::Normal), 8 << 20);
        assert_eq!(effective_retain_cap(RamLevel::Moderate), 4 << 20);
        assert_eq!(effective_retain_cap(RamLevel::High), 2 << 20);
        assert_eq!(effective_retain_cap(RamLevel::Critical), 0);

        trim_current_thread(RamLevel::Critical);
        assert_eq!(retained(), (0, 0));

        // Seed [4 MiB, 4 MiB] under Normal (8 MiB total).
        let mut r4 = Vec::with_capacity(4 << 20);
        r4.resize(4 << 20, 0x11);
        let r4_ptr = r4.as_ptr();
        let mut i4 = Vec::with_capacity(4 << 20);
        i4.resize(4 << 20, 0x22);
        retain_in_idle(&mut r4, Slot::Read, effective_retain_cap(RamLevel::Normal));
        retain_in_idle(&mut i4, Slot::Intermediate, effective_retain_cap(RamLevel::Normal));
        assert_eq!(retained(), (4 << 20, 4 << 20));

        // Moderate (4 MiB cap): sheds Intermediate, keeps the 4 MiB Read slot warm.
        trim_current_thread(RamLevel::Moderate);
        assert_eq!(retained(), (4 << 20, 0));
        let mut reused =
            Scratch::take_with_cap(Slot::Read, 1 << 20, effective_retain_cap(RamLevel::Moderate))
                .unwrap();
        assert_eq!(reused.as_ptr(), r4_ptr);
        let mut returned = std::mem::take(&mut reused.bytes);
        drop(reused);
        retain_in_idle(&mut returned, Slot::Read, effective_retain_cap(RamLevel::Moderate));
        assert_eq!(retained(), (4 << 20, 0));

        // High (2 MiB cap): oversized 4 MiB Read buffer is dropped; [2 MiB, 2 MiB] trims to 2 MiB.
        trim_current_thread(RamLevel::High);
        assert_eq!(retained(), (0, 0));
        let mut r2 = vec![0u8; 2 << 20];
        let mut i2 = vec![0u8; 2 << 20];
        retain_in_idle(&mut r2, Slot::Read, effective_retain_cap(RamLevel::Moderate));
        retain_in_idle(&mut i2, Slot::Intermediate, effective_retain_cap(RamLevel::Moderate));
        assert_eq!(retained(), (2 << 20, 2 << 20));
        trim_current_thread(RamLevel::High);
        assert_eq!(retained(), (2 << 20, 0));

        // Critical (0 cap): clears all retained capacity and refuses new retention.
        trim_current_thread(RamLevel::Critical);
        assert_eq!(retained(), (0, 0));
        let mut tiny = vec![0u8; 4096];
        retain_in_idle(&mut tiny, Slot::Read, effective_retain_cap(RamLevel::Critical));
        assert_eq!(retained(), (0, 0));
    }
}
