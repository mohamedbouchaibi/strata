//! Physical frames, kernel page tables and the kernel heap.
//!
//! The kernel identity-maps RAM (VA == PA), so a physical address is usable as
//! a pointer both before and after paging is enabled. User address spaces
//! (Phase 3) will use ranges that do not overlap kernel mappings.

use crate::println;
use crate::sync::IrqSpinLock;
use core::alloc::{GlobalAlloc, Layout};
use kcore::fdt::Platform;
use kcore::frame::{self, FrameAllocator};
use kcore::heap::{FrameSource, Heap, HeapStats};
use kcore::sv39::{PageTable, TableMemory, PTE_G, PTE_R, PTE_W, PTE_X};
use kcore::{align_down, align_up, Region, PAGE_SIZE};

pub static FRAMES: IrqSpinLock<Option<FrameAllocator<'static>>> = IrqSpinLock::new(None);
static KERNEL_PT: IrqSpinLock<Option<PageTable>> = IrqSpinLock::new(None);

extern "C" {
    static __kernel_start: u8;
    static __text_end: u8;
    static __rodata_end: u8;
    static __stack_guard: u8;
    static __kernel_end: u8;
}

#[derive(Clone, Copy)]
pub struct KernelLayout {
    pub start: usize,
    pub text_end: usize,
    pub rodata_end: usize,
    pub stack_guard: usize,
    pub end: usize,
}

pub fn kernel_layout() -> KernelLayout {
    // SAFETY: linker-defined symbols; only their addresses are taken.
    unsafe {
        KernelLayout {
            start: &__kernel_start as *const u8 as usize,
            text_end: &__text_end as *const u8 as usize,
            rodata_end: &__rodata_end as *const u8 as usize,
            stack_guard: &__stack_guard as *const u8 as usize,
            end: &__kernel_end as *const u8 as usize,
        }
    }
}

fn kernel_region(p: &Platform, k: &KernelLayout) -> Region {
    *p.memory
        .as_slice()
        .iter()
        .find(|r| r.contains(k.start as u64) && r.end() >= k.end as u64)
        .expect("kernel image is not inside a RAM region")
}

/// Sets up the frame allocator over all RAM listed in the device tree.
///
/// Excluded: everything in the kernel's RAM region below the kernel (assumed
/// firmware), the kernel image, the allocator's own bitmaps, the DTB, and all
/// reserved regions from the tree.
pub fn init_frames(p: &Platform, dtb: usize) {
    let mem = p.memory.as_slice();
    assert!(!mem.is_empty(), "device tree lists no memory");
    let lo = align_down(
        mem.iter().map(|r| r.base).min().unwrap() as usize,
        PAGE_SIZE,
    );
    let hi = align_down(
        mem.iter().map(|r| r.end()).max().unwrap() as usize,
        PAGE_SIZE,
    );
    let frames = (hi - lo) / PAGE_SIZE;

    let k = kernel_layout();
    let words = frame::storage_words(frames);
    let store_start = k.end;
    let store_end = align_up(store_start + words * 8, PAGE_SIZE);
    let store = Region {
        base: store_start as u64,
        size: (store_end - store_start) as u64,
    };
    let dtb_region = Region {
        base: dtb as u64,
        size: p.total_size as u64,
    };
    assert!(
        kernel_region(p, &k).end() >= store_end as u64
            && !store.overlaps(&dtb_region)
            && !p.reserved.as_slice().iter().any(|r| r.overlaps(&store)),
        "no room for the frame bitmap after the kernel"
    );
    // SAFETY: [store_start, store_end) is RAM after the kernel image that no
    // one else uses (checked above) and is reserved below before any frame is
    // handed out. Alignment: k.end is page-aligned.
    let storage = unsafe { core::slice::from_raw_parts_mut(store_start as *mut u64, words) };
    let mut fa = FrameAllocator::new(lo, frames, storage).expect("frame allocator");
    for r in mem {
        fa.add_free(r.base as usize, r.end() as usize);
    }
    let total = fa.free_count();
    fa.reserve(kernel_region(p, &k).base as usize, store_end);
    fa.reserve(dtb, dtb + p.total_size);
    for r in p.reserved.as_slice() {
        fa.reserve(r.base as usize, r.end() as usize);
    }
    println!(
        "memory: {} MiB RAM, {} frames free, {} reserved (firmware, kernel, bitmap, dtb)",
        (total * PAGE_SIZE) >> 20,
        fa.free_count(),
        total - fa.free_count()
    );
    *FRAMES.lock() = Some(fa);
}

struct IdentityTables;

impl TableMemory for IdentityTables {
    fn alloc_table(&mut self) -> Option<usize> {
        let pa = FRAMES.lock().as_mut()?.alloc()?;
        // SAFETY: a frame we now own, identity-mapped.
        unsafe { core::ptr::write_bytes(pa as *mut u8, 0, PAGE_SIZE) };
        Some(pa)
    }
    fn table_ptr(&mut self, pa: usize) -> *mut [u64; 512] {
        pa as *mut [u64; 512]
    }
}

fn map_range(pt: &mut PageTable, start: usize, end: usize, flags: u64) -> usize {
    let mut n = 0;
    for va in (align_down(start, PAGE_SIZE)..align_up(end, PAGE_SIZE)).step_by(PAGE_SIZE) {
        pt.map(&mut IdentityTables, va, va, flags | PTE_G)
            .unwrap_or_else(|e| panic!("map {va:#x}: {e:?}"));
        n += 1;
    }
    n
}

/// Builds the kernel page table and turns on Sv39.
///
/// Mapped, identity, global:
/// - kernel text R+X, rodata R, data/bss/stacks R+W, stack guard unmapped;
/// - all other RAM R+W, except firmware below the kernel and reserved regions;
/// - UART and test device MMIO R+W.
pub fn init_paging(p: &Platform) {
    let k = kernel_layout();
    let mut pt = PageTable::new(&mut IdentityTables).expect("no frame for root page table");
    let free_before = FRAMES.lock().as_ref().unwrap().free_count();

    let mut pages = 0;
    pages += map_range(&mut pt, k.start, k.text_end, PTE_R | PTE_X);
    pages += map_range(&mut pt, k.text_end, k.rodata_end, PTE_R);
    pages += map_range(&mut pt, k.rodata_end, k.stack_guard, PTE_R | PTE_W);
    pages += map_range(&mut pt, k.stack_guard + PAGE_SIZE, k.end, PTE_R | PTE_W);

    let kregion = kernel_region(p, &k);
    for r in p.memory.as_slice() {
        let start = if *r == kregion {
            k.end
        } else {
            r.base as usize
        };
        for va in
            (align_up(start, PAGE_SIZE)..align_down(r.end() as usize, PAGE_SIZE)).step_by(PAGE_SIZE)
        {
            let page = Region {
                base: va as u64,
                size: PAGE_SIZE as u64,
            };
            if p.reserved.as_slice().iter().any(|res| res.overlaps(&page)) {
                continue;
            }
            pages += map_range(&mut pt, va, va + PAGE_SIZE, PTE_R | PTE_W);
        }
    }
    for dev in [p.uart, p.test_device].into_iter().flatten() {
        pages += map_range(
            &mut pt,
            dev.base as usize,
            dev.end() as usize,
            PTE_R | PTE_W,
        );
    }

    let tables = free_before - FRAMES.lock().as_ref().unwrap().free_count();
    let satp = pt.satp(0);
    // SAFETY: the new table identity-maps everything the kernel touches from
    // here on (code, data, stack, RAM, console, test device), so execution
    // continues at the same addresses.
    unsafe {
        core::arch::asm!("sfence.vma zero, zero", "csrw satp, {}", "sfence.vma zero, zero", in(reg) satp);
    }
    println!(
        "paging: sv39 enabled, {} pages mapped, {} table frames, root {:#x}",
        pages,
        tables,
        pt.root()
    );
    *KERNEL_PT.lock() = Some(pt);
}

/// Software walk of the kernel page table: (physical address, leaf PTE).
pub fn translate(va: usize) -> Option<(usize, u64)> {
    KERNEL_PT
        .lock()
        .as_ref()?
        .translate(&mut IdentityTables, va)
}

struct KernelFrames;

impl FrameSource for KernelFrames {
    fn alloc_frames(&mut self, n: usize) -> Option<usize> {
        let mut frames = FRAMES.lock();
        let fa = frames.as_mut()?;
        if n == 1 {
            fa.alloc()
        } else {
            fa.alloc_contiguous(n)
        }
    }
    fn free_frames(&mut self, addr: usize, n: usize) {
        FRAMES
            .lock()
            .as_mut()
            .expect("frame allocator")
            .free_contiguous(addr, n)
            .unwrap_or_else(|e| panic!("heap freed bad frames {addr:#x}+{n}: {e:?}"));
    }
}

struct KernelHeap(IrqSpinLock<Heap>);

// SAFETY: Heap upholds the GlobalAlloc contract for supported layouts and
// returns null otherwise; all access is serialised by the lock.
unsafe impl GlobalAlloc for KernelHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.0.lock().alloc(&mut KernelFrames, layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: forwarded GlobalAlloc contract.
        unsafe { self.0.lock().dealloc(&mut KernelFrames, ptr, layout) }
    }
}

#[global_allocator]
static HEAP: KernelHeap = KernelHeap(IrqSpinLock::new(Heap::new()));

pub fn heap_stats() -> HeapStats {
    HEAP.0.lock().stats()
}
