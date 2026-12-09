//! Kernel heap: segregated free lists for small objects, whole frames for
//! large ones.
//!
//! - Requests of up to 2048 bytes (after rounding size up to the alignment)
//!   are served from power-of-two size classes 16..=2048. Each class carves
//!   4 KiB frames into equal blocks, so every block is aligned to its size.
//!   Free blocks are kept on an intrusive singly linked list. Frames given to
//!   a class are never returned to the frame source.
//! - Larger requests take `ceil(size / 4096)` contiguous frames and give them
//!   back on free. Alignment above 4096 is not supported (returns null).
//!
//! No headers are stored: `dealloc` recomputes the class from the layout, as
//! `GlobalAlloc` guarantees the same layout is passed back.

use crate::PAGE_SIZE;
use core::alloc::Layout;
use core::ptr;

pub trait FrameSource {
    /// Returns the address of `n` contiguous, writable frames.
    fn alloc_frames(&mut self, n: usize) -> Option<usize>;
    fn free_frames(&mut self, addr: usize, n: usize);
}

const MIN_CLASS: usize = 16;
const MAX_CLASS: usize = 2048;
const NUM_CLASSES: usize = 8; // 16, 32, ..., 2048

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct HeapStats {
    pub small_live: usize,
    pub large_live_frames: usize,
    pub class_frames: usize,
}

pub struct Heap {
    free_lists: [usize; NUM_CLASSES],
    stats: HeapStats,
}

enum Kind {
    Small(usize),
    Large(usize),
    Unsupported,
}

fn classify(layout: Layout) -> Kind {
    let size = layout.size().max(layout.align()).max(MIN_CLASS);
    if size <= MAX_CLASS {
        let class = size.next_power_of_two();
        Kind::Small(class.trailing_zeros() as usize - MIN_CLASS.trailing_zeros() as usize)
    } else if layout.align() <= PAGE_SIZE {
        Kind::Large(layout.size().div_ceil(PAGE_SIZE))
    } else {
        Kind::Unsupported
    }
}

impl Default for Heap {
    fn default() -> Self {
        Self::new()
    }
}

impl Heap {
    pub const fn new() -> Self {
        Heap {
            free_lists: [0; NUM_CLASSES],
            stats: HeapStats {
                small_live: 0,
                large_live_frames: 0,
                class_frames: 0,
            },
        }
    }

    pub fn stats(&self) -> HeapStats {
        self.stats
    }

    pub fn alloc(&mut self, src: &mut impl FrameSource, layout: Layout) -> *mut u8 {
        match classify(layout) {
            Kind::Small(c) => {
                if self.free_lists[c] == 0 && !self.refill(src, c) {
                    return ptr::null_mut();
                }
                let block = self.free_lists[c];
                // SAFETY: every list entry is a block we carved from a frame
                // the source gave us; its first word holds the next pointer.
                self.free_lists[c] = unsafe { (block as *const usize).read() };
                self.stats.small_live += 1;
                block as *mut u8
            }
            Kind::Large(n) => match src.alloc_frames(n) {
                Some(addr) => {
                    self.stats.large_live_frames += n;
                    addr as *mut u8
                }
                None => ptr::null_mut(),
            },
            Kind::Unsupported => ptr::null_mut(),
        }
    }

    /// # Safety
    /// `p` must have been returned by `alloc` on this heap with the same
    /// `layout` and source, and not freed since.
    pub unsafe fn dealloc(&mut self, src: &mut impl FrameSource, p: *mut u8, layout: Layout) {
        match classify(layout) {
            Kind::Small(c) => {
                // SAFETY: per the contract, p is a block of class c we own again.
                unsafe { (p as *mut usize).write(self.free_lists[c]) };
                self.free_lists[c] = p as usize;
                self.stats.small_live -= 1;
            }
            Kind::Large(n) => {
                src.free_frames(p as usize, n);
                self.stats.large_live_frames -= n;
            }
            Kind::Unsupported => {}
        }
    }

    fn refill(&mut self, src: &mut impl FrameSource, c: usize) -> bool {
        let Some(frame) = src.alloc_frames(1) else {
            return false;
        };
        let size = MIN_CLASS << c;
        // Push in reverse so blocks come out in address order.
        for i in (0..PAGE_SIZE / size).rev() {
            let block = frame + i * size;
            // SAFETY: block lies inside a frame the source just gave us.
            unsafe { (block as *mut usize).write(self.free_lists[c]) };
            self.free_lists[c] = block;
        }
        self.stats.class_frames += 1;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::alloc::{alloc, dealloc};
    use std::collections::BTreeMap;
    use std::vec::Vec;

    /// Hands out real host memory, page-aligned, up to a frame limit.
    struct HostFrames {
        live: BTreeMap<usize, usize>,
        limit: usize,
        in_use: usize,
    }

    impl HostFrames {
        fn new(limit: usize) -> Self {
            HostFrames {
                live: BTreeMap::new(),
                limit,
                in_use: 0,
            }
        }
    }

    impl FrameSource for HostFrames {
        fn alloc_frames(&mut self, n: usize) -> Option<usize> {
            if self.in_use + n > self.limit {
                return None;
            }
            let l = Layout::from_size_align(n * PAGE_SIZE, PAGE_SIZE).unwrap();
            let p = unsafe { alloc(l) } as usize;
            self.live.insert(p, n);
            self.in_use += n;
            Some(p)
        }
        fn free_frames(&mut self, addr: usize, n: usize) {
            assert_eq!(self.live.remove(&addr), Some(n), "bad free_frames");
            self.in_use -= n;
            unsafe {
                dealloc(
                    addr as *mut u8,
                    Layout::from_size_align(n * PAGE_SIZE, PAGE_SIZE).unwrap(),
                )
            };
        }
    }

    impl Drop for HostFrames {
        fn drop(&mut self) {
            for (&a, &n) in &self.live {
                unsafe {
                    dealloc(
                        a as *mut u8,
                        Layout::from_size_align(n * PAGE_SIZE, PAGE_SIZE).unwrap(),
                    )
                };
            }
        }
    }

    fn layout(size: usize, align: usize) -> Layout {
        Layout::from_size_align(size, align).unwrap()
    }

    #[test]
    fn alignment_for_all_small_shapes() {
        let mut src = HostFrames::new(1000);
        let mut h = Heap::new();
        for size in [1, 7, 16, 17, 100, 1000, 2047, 2048] {
            for align in [1, 8, 64, 256, 2048] {
                let l = layout(size, align);
                let p = h.alloc(&mut src, l);
                assert!(!p.is_null());
                assert_eq!(p as usize % align, 0, "size {size} align {align}");
                unsafe { h.dealloc(&mut src, p, l) };
            }
        }
        assert_eq!(h.stats().small_live, 0);
    }

    #[test]
    fn freed_block_is_reused() {
        let mut src = HostFrames::new(10);
        let mut h = Heap::new();
        let l = layout(40, 8);
        let a = h.alloc(&mut src, l);
        unsafe { h.dealloc(&mut src, a, l) };
        assert_eq!(h.alloc(&mut src, l), a);
    }

    #[test]
    fn large_allocations_return_frames() {
        let mut src = HostFrames::new(10);
        let mut h = Heap::new();
        let l = layout(3 * PAGE_SIZE + 1, 4096);
        let p = h.alloc(&mut src, l);
        assert!(!p.is_null());
        assert_eq!(p as usize % PAGE_SIZE, 0);
        assert_eq!(src.in_use, 4);
        assert_eq!(h.stats().large_live_frames, 4);
        unsafe { h.dealloc(&mut src, p, l) };
        assert_eq!(src.in_use, 0);
        // Alignment above a page is refused.
        assert!(h.alloc(&mut src, layout(8192, 8192)).is_null());
    }

    #[test]
    fn exhaustion_returns_null() {
        let mut src = HostFrames::new(1);
        let mut h = Heap::new();
        let l = layout(2048, 8);
        assert!(!h.alloc(&mut src, l).is_null());
        assert!(!h.alloc(&mut src, l).is_null());
        assert!(h.alloc(&mut src, l).is_null());
        assert!(h.alloc(&mut src, layout(5000, 8)).is_null());
    }

    /// Random alloc/free with each block filled with a tag; any overlap between
    /// live blocks corrupts a tag and is caught on free.
    #[test]
    fn random_ops_no_overlap() {
        let mut src = HostFrames::new(usize::MAX / 2);
        let mut h = Heap::new();
        let mut live: Vec<(*mut u8, Layout, u8)> = Vec::new();
        let mut rng = 0x9e37_79b9_7f4a_7c15u64;
        for step in 0..30_000u32 {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            if live.is_empty() || rng % 5 < 3 {
                let size = 1 + (rng >> 8) as usize % 6000;
                let align = 1 << ((rng >> 32) % 8);
                let l = layout(size, align);
                let p = h.alloc(&mut src, l);
                assert!(!p.is_null());
                let tag = step as u8;
                unsafe { p.write_bytes(tag, size) };
                live.push((p, l, tag));
            } else {
                let i = (rng >> 16) as usize % live.len();
                let (p, l, tag) = live.swap_remove(i);
                let bytes = unsafe { core::slice::from_raw_parts(p, l.size()) };
                assert!(bytes.iter().all(|&b| b == tag), "block overwritten");
                unsafe { h.dealloc(&mut src, p, l) };
            }
        }
    }
}
