//! Physical frame allocator.
//!
//! Two bitmaps over a contiguous span of frames:
//! - `managed`: the frame is usable RAM (not a hole, not reserved);
//! - `used`: the frame is currently allocated.
//!
//! Invariants (checked by tests, relied on by the kernel):
//! - `used ⊆ managed`.
//! - `alloc` returns only frames that are managed and not used, and marks them used.
//! - `free` of a frame that is not managed, or managed but not used, is an
//!   error and changes nothing. In particular a double free is detected.
//! - `free_count` equals |managed \ used|.

use crate::PAGE_SIZE;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameError {
    Misaligned,
    OutOfRange,
    NotManaged,
    DoubleFree,
    StorageTooSmall,
}

pub struct FrameAllocator<'a> {
    base: usize,
    frames: usize,
    managed: &'a mut [u64],
    used: &'a mut [u64],
    free: usize,
    hint: usize,
}

/// Number of u64 words of storage `new` needs for `frames` frames.
pub const fn storage_words(frames: usize) -> usize {
    2 * frames.div_ceil(64)
}

impl<'a> FrameAllocator<'a> {
    /// Manages `frames` frames starting at physical address `base`. All frames
    /// start unmanaged; add RAM with [`add_free`](Self::add_free).
    pub fn new(base: usize, frames: usize, storage: &'a mut [u64]) -> Result<Self, FrameError> {
        if !base.is_multiple_of(PAGE_SIZE) {
            return Err(FrameError::Misaligned);
        }
        let words = frames.div_ceil(64);
        if storage.len() < 2 * words {
            return Err(FrameError::StorageTooSmall);
        }
        let (managed, rest) = storage.split_at_mut(words);
        let used = &mut rest[..words];
        managed.fill(0);
        used.fill(0);
        Ok(FrameAllocator {
            base,
            frames,
            managed,
            used,
            free: 0,
            hint: 0,
        })
    }

    pub fn total_managed(&self) -> usize {
        (0..self.frames).filter(|&i| get(self.managed, i)).count()
    }

    /// Whether `pa` lies inside the span this allocator covers (RAM, holes
    /// and reserved frames included). Device memory lies outside it.
    pub fn in_span(&self, pa: usize) -> bool {
        pa >= self.base && pa < self.base + self.frames * PAGE_SIZE
    }

    pub fn free_count(&self) -> usize {
        self.free
    }

    fn index_range(&self, start: usize, end: usize) -> (usize, usize) {
        let lo = start.max(self.base);
        let hi = end.min(self.base + self.frames * PAGE_SIZE);
        if lo >= hi {
            return (0, 0);
        }
        let first = (lo - self.base).div_ceil(PAGE_SIZE);
        let last = (hi - self.base) / PAGE_SIZE;
        (first, last.max(first))
    }

    /// Marks every whole frame inside `[start, end)` as usable RAM. Partial
    /// frames at either end are ignored. Returns how many frames were added.
    pub fn add_free(&mut self, start: usize, end: usize) -> usize {
        let (first, last) = self.index_range(start, end);
        let mut n = 0;
        for i in first..last {
            if !get(self.managed, i) {
                set(self.managed, i, true);
                n += 1;
                if !get(self.used, i) {
                    self.free += 1;
                }
            }
        }
        n
    }

    /// Removes every frame touching `[start, end)` from the managed set, so it
    /// is never handed out. Frames partially covered are removed too. Returns
    /// how many free frames were removed. Reserving an allocated frame is a
    /// caller bug; the frame stays allocated and becomes unfreeable.
    pub fn reserve(&mut self, start: usize, end: usize) -> usize {
        if end <= start {
            return 0;
        }
        let start = crate::align_down(start, PAGE_SIZE);
        let end = crate::align_up(end, PAGE_SIZE);
        let (first, last) = self.index_range(start, end);
        let mut n = 0;
        for i in first..last {
            if get(self.managed, i) {
                set(self.managed, i, false);
                if !get(self.used, i) {
                    self.free -= 1;
                    n += 1;
                }
            }
        }
        n
    }

    fn is_free(&self, i: usize) -> bool {
        get(self.managed, i) && !get(self.used, i)
    }

    pub fn alloc(&mut self) -> Option<usize> {
        if self.free == 0 {
            return None;
        }
        for k in 0..self.frames {
            let i = (self.hint + k) % self.frames;
            if self.is_free(i) {
                set(self.used, i, true);
                self.free -= 1;
                self.hint = (i + 1) % self.frames;
                return Some(self.base + i * PAGE_SIZE);
            }
        }
        unreachable!("free count says a frame is free but none was found")
    }

    /// First-fit allocation of `n` physically contiguous frames.
    pub fn alloc_contiguous(&mut self, n: usize) -> Option<usize> {
        self.alloc_contiguous_aligned(n, 1)
    }

    /// First-fit allocation of `n` contiguous frames whose first frame's
    /// physical address is a multiple of `align` frames (a power of two).
    pub fn alloc_contiguous_aligned(&mut self, n: usize, align: usize) -> Option<usize> {
        if n == 0 || n > self.free || !align.is_power_of_two() {
            return None;
        }
        let align_bytes = align * PAGE_SIZE;
        let mut first = (crate::align_up(self.base, align_bytes) - self.base) / PAGE_SIZE;
        while first + n <= self.frames {
            match (first..first + n).find(|&i| !self.is_free(i)) {
                None => {
                    for j in first..first + n {
                        set(self.used, j, true);
                    }
                    self.free -= n;
                    return Some(self.base + first * PAGE_SIZE);
                }
                // Skip past the busy frame, to the next aligned candidate.
                Some(busy) => {
                    first = crate::align_up(busy + 1 + self.base / PAGE_SIZE, align)
                        - self.base / PAGE_SIZE
                }
            }
        }
        None
    }

    fn index_of(&self, pa: usize) -> Result<usize, FrameError> {
        if !pa.is_multiple_of(PAGE_SIZE) {
            return Err(FrameError::Misaligned);
        }
        if pa < self.base || pa >= self.base + self.frames * PAGE_SIZE {
            return Err(FrameError::OutOfRange);
        }
        Ok((pa - self.base) / PAGE_SIZE)
    }

    fn check_freeable(&self, i: usize) -> Result<(), FrameError> {
        if !get(self.managed, i) {
            return Err(FrameError::NotManaged);
        }
        if !get(self.used, i) {
            return Err(FrameError::DoubleFree);
        }
        Ok(())
    }

    pub fn free(&mut self, pa: usize) -> Result<(), FrameError> {
        self.free_contiguous(pa, 1)
    }

    /// Frees `n` frames starting at `pa`. Either all are freed or, on error,
    /// none are.
    pub fn free_contiguous(&mut self, pa: usize, n: usize) -> Result<(), FrameError> {
        let first = self.index_of(pa)?;
        if n == 0 {
            return Ok(());
        }
        let last = first.checked_add(n - 1).ok_or(FrameError::OutOfRange)?;
        if last >= self.frames {
            return Err(FrameError::OutOfRange);
        }
        for i in first..=last {
            self.check_freeable(i)?;
        }
        for i in first..=last {
            set(self.used, i, false);
        }
        self.free += n;
        Ok(())
    }
}

fn get(bits: &[u64], i: usize) -> bool {
    bits[i / 64] & (1 << (i % 64)) != 0
}

fn set(bits: &mut [u64], i: usize, v: bool) {
    if v {
        bits[i / 64] |= 1 << (i % 64);
    } else {
        bits[i / 64] &= !(1 << (i % 64));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::vec;
    use std::vec::Vec;

    const BASE: usize = 0x8000_0000;
    const P: usize = PAGE_SIZE;

    fn with<R>(frames: usize, f: impl FnOnce(&mut FrameAllocator) -> R) -> R {
        let mut storage = vec![0u64; storage_words(frames)];
        let mut fa = FrameAllocator::new(BASE, frames, &mut storage).unwrap();
        f(&mut fa)
    }

    #[test]
    fn construction_errors() {
        let mut s = vec![0u64; 1];
        assert_eq!(
            FrameAllocator::new(BASE, 64, &mut s).err(),
            Some(FrameError::StorageTooSmall)
        );
        let mut s = vec![0u64; 2];
        assert_eq!(
            FrameAllocator::new(BASE + 1, 64, &mut s).err(),
            Some(FrameError::Misaligned)
        );
        assert!(FrameAllocator::new(BASE, 64, &mut s).is_ok());
    }

    #[test]
    fn nothing_allocatable_until_added() {
        with(100, |fa| {
            assert_eq!(fa.alloc(), None);
            assert_eq!(fa.free_count(), 0);
        });
    }

    #[test]
    fn exhaust_and_refill() {
        with(130, |fa| {
            assert_eq!(fa.add_free(BASE, BASE + 130 * P), 130);
            let mut got = BTreeSet::new();
            while let Some(pa) = fa.alloc() {
                assert!(pa % P == 0 && (BASE..BASE + 130 * P).contains(&pa));
                assert!(got.insert(pa), "frame {pa:#x} handed out twice");
            }
            assert_eq!(got.len(), 130);
            assert_eq!(fa.free_count(), 0);
            for &pa in &got {
                fa.free(pa).unwrap();
            }
            assert_eq!(fa.free_count(), 130);
        });
    }

    #[test]
    fn free_errors_change_nothing() {
        with(64, |fa| {
            fa.add_free(BASE, BASE + 32 * P);
            let a = fa.alloc().unwrap();
            fa.free(a).unwrap();
            assert_eq!(fa.free(a), Err(FrameError::DoubleFree));
            assert_eq!(fa.free(a + 1), Err(FrameError::Misaligned));
            assert_eq!(fa.free(BASE - P), Err(FrameError::OutOfRange));
            assert_eq!(fa.free(BASE + 64 * P), Err(FrameError::OutOfRange));
            // Frame 40 is inside the span but was never added.
            assert_eq!(fa.free(BASE + 40 * P), Err(FrameError::NotManaged));
            assert_eq!(fa.free_count(), 32);
        });
    }

    #[test]
    fn partial_pages_and_clamping() {
        with(10, |fa| {
            // [BASE+1, BASE+3P+5): only frames 1 and 2 are whole.
            assert_eq!(fa.add_free(BASE + 1, BASE + 3 * P + 5), 2);
            // Outside the span entirely.
            assert_eq!(fa.add_free(0, BASE), 0);
            assert_eq!(fa.add_free(BASE + 20 * P, BASE + 30 * P), 0);
            // Overlapping the end is clamped.
            assert_eq!(fa.add_free(BASE + 8 * P, BASE + 30 * P), 2);
            assert_eq!(fa.free_count(), 4);
            // Adding again is idempotent.
            assert_eq!(fa.add_free(BASE, BASE + 10 * P), 6);
            assert_eq!(fa.free_count(), 10);
        });
    }

    #[test]
    fn reserve_covers_partial_frames() {
        with(10, |fa| {
            fa.add_free(BASE, BASE + 10 * P);
            // One byte into frame 3 through one byte into frame 5: removes 3, 4, 5.
            assert_eq!(fa.reserve(BASE + 3 * P + 1, BASE + 5 * P + 1), 3);
            assert_eq!(fa.free_count(), 7);
            let mut got = Vec::new();
            while let Some(pa) = fa.alloc() {
                got.push((pa - BASE) / P);
            }
            got.sort();
            assert_eq!(got, [0, 1, 2, 6, 7, 8, 9]);
            assert_eq!(fa.free(BASE + 4 * P), Err(FrameError::NotManaged));
            assert_eq!(fa.reserve(BASE, BASE), 0);
        });
    }

    #[test]
    fn contiguous() {
        with(16, |fa| {
            fa.add_free(BASE, BASE + 16 * P);
            fa.reserve(BASE + 3 * P, BASE + 4 * P); // hole at 3
            assert_eq!(fa.alloc_contiguous(0), None);
            assert_eq!(fa.alloc_contiguous(16), None);
            assert_eq!(fa.alloc_contiguous(3), Some(BASE));
            assert_eq!(fa.alloc_contiguous(2), Some(BASE + 4 * P));
            assert_eq!(fa.alloc_contiguous(11), None);
            assert_eq!(fa.alloc_contiguous(10), Some(BASE + 6 * P));
            assert_eq!(fa.free_count(), 0);
            // Freeing a run that includes a free frame fails atomically.
            fa.free(BASE + 5 * P).unwrap();
            assert_eq!(
                fa.free_contiguous(BASE + 4 * P, 2),
                Err(FrameError::DoubleFree)
            );
            assert_eq!(fa.free_count(), 1);
            assert_eq!(
                fa.free_contiguous(BASE + 14 * P, 3),
                Err(FrameError::OutOfRange)
            );
            fa.free_contiguous(BASE, 3).unwrap();
            assert_eq!(fa.free_count(), 4);
        });
    }

    #[test]
    fn contiguous_aligned() {
        with(64, |fa| {
            fa.add_free(BASE, BASE + 64 * P);
            assert_eq!(fa.alloc_contiguous_aligned(4, 3), None, "non power of two");
            fa.reserve(BASE + 17 * P, BASE + 18 * P);
            let a = fa.alloc().unwrap(); // frame 0
            assert_eq!(a, BASE);
            // Frame 0 busy and frame 17 reserved: first 16-aligned run of 16 is at 32.
            assert_eq!(fa.alloc_contiguous_aligned(16, 16), Some(BASE + 32 * P));
            assert_eq!(fa.alloc_contiguous_aligned(16, 16), Some(BASE + 48 * P));
            assert_eq!(fa.alloc_contiguous_aligned(16, 16), None);
            assert_eq!(fa.alloc_contiguous_aligned(8, 8), Some(BASE + 8 * P));
        });
        // Base not aligned to the request: candidates are aligned in physical
        // address terms, not relative to the base.
        let mut storage = vec![0u64; storage_words(64)];
        let mut fa = FrameAllocator::new(BASE + 3 * P, 64, &mut storage).unwrap();
        fa.add_free(BASE, BASE + 100 * P);
        let pa = fa.alloc_contiguous_aligned(4, 4).unwrap();
        assert_eq!(pa, BASE + 4 * P);
        assert_eq!(pa % (4 * P), 0);
    }

    /// Random alloc/free sequence checked against a set-based model.
    #[test]
    fn matches_model_under_random_ops() {
        let frames = 200;
        with(frames, |fa| {
            fa.add_free(BASE, BASE + frames * P);
            fa.reserve(BASE + 50 * P, BASE + 60 * P);
            let mut model: BTreeSet<usize> = BTreeSet::new();
            let mut rng = 0x2545_f491_4f6c_dd1du64;
            for _ in 0..20_000 {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                match rng % 3 {
                    0 | 1 => match fa.alloc() {
                        Some(pa) => {
                            assert!(!(BASE + 50 * P..BASE + 60 * P).contains(&pa));
                            assert!(model.insert(pa));
                        }
                        None => assert_eq!(model.len(), frames - 10),
                    },
                    _ => {
                        let pa = BASE + (rng as usize >> 8) % frames * P;
                        let expect_ok = model.remove(&pa);
                        assert_eq!(fa.free(pa).is_ok(), expect_ok);
                    }
                }
                assert_eq!(fa.free_count(), frames - 10 - model.len());
            }
        });
    }
}
