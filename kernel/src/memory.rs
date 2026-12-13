//! Physical frames, kernel page tables and the kernel heap.
//!
//! The kernel identity-maps RAM (VA == PA), so a physical address is usable as
//! a pointer both before and after paging is enabled. User address spaces
//! (Phase 3) will use ranges that do not overlap kernel mappings.

use crate::println;
use crate::sync::IrqSpinLock;
use core::alloc::{GlobalAlloc, Layout};
use kcore::abi::{USER_BASE, USER_ROOT_SLOTS};
use kcore::fdt::Platform;
use kcore::frame::{self, FrameAllocator};
use kcore::heap::{FrameSource, Heap, HeapStats};
use kcore::sv39::{MapError, PageTable, TableMemory, PTE_G, PTE_R, PTE_U, PTE_W, PTE_X};
use kcore::{align_down, align_up, Region, PAGE_SIZE};

// Lock order, outermost first: HEAP, KERNEL_PT, FRAMES.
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
/// - UART, test device, PLIC and virtio-mmio registers R+W.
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
    let virtio = p.virtio().iter().map(|v| v.region);
    for dev in [p.uart, p.test_device, p.plic]
        .into_iter()
        .flatten()
        .chain(virtio.clone())
    {
        pages += map_range(
            &mut pt,
            dev.base as usize,
            dev.end() as usize,
            PTE_R | PTE_W,
        );
    }
    // The user range must stay free of kernel mappings: processes share the
    // kernel's root slots below it and own the slots above.
    let highest = p
        .memory
        .as_slice()
        .iter()
        .chain(p.uart.iter())
        .chain(p.test_device.iter())
        .chain(p.plic.iter())
        .copied()
        .chain(virtio)
        .map(|r| r.end() as usize)
        .max()
        .unwrap();
    assert!(
        highest <= USER_BASE,
        "kernel mapping at {highest:#x} overlaps the user range"
    );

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

pub fn alloc_zeroed_frame() -> Option<usize> {
    IdentityTables.alloc_table()
}

pub fn free_frame(pa: usize) {
    FRAMES
        .lock()
        .as_mut()
        .expect("frame allocator")
        .free(pa)
        .unwrap_or_else(|e| panic!("free frame {pa:#x}: {e:?}"));
}

fn sfence_all() {
    // SAFETY: flushing the TLB has no memory effects beyond consistency.
    unsafe { core::arch::asm!("sfence.vma zero, zero") };
}

/// Size and alignment of a kernel stack slot: 4 KiB guard + 60 KiB stack.
pub const KERNEL_STACK_SLOT: usize = 64 * 1024;
const KERNEL_STACK_FRAMES: usize = KERNEL_STACK_SLOT / PAGE_SIZE;

/// Allocates a kernel stack slot and unmaps its guard page. Returns the slot
/// base; the stack top is `base + KERNEL_STACK_SLOT`.
pub fn alloc_kernel_stack() -> Option<usize> {
    let mut kpt = KERNEL_PT.lock();
    let base = FRAMES
        .lock()
        .as_mut()?
        .alloc_contiguous_aligned(KERNEL_STACK_FRAMES, KERNEL_STACK_FRAMES)?;
    kpt.as_mut()?
        .unmap(&mut IdentityTables, base)
        .unwrap_or_else(|e| panic!("unmap kernel stack guard {base:#x}: {e:?}"));
    sfence_all();
    Some(base)
}

pub fn free_kernel_stack(base: usize) {
    let mut kpt = KERNEL_PT.lock();
    kpt.as_mut()
        .expect("kernel page table")
        .map(&mut IdentityTables, base, base, PTE_R | PTE_W | PTE_G)
        .unwrap_or_else(|e| panic!("remap kernel stack guard {base:#x}: {e:?}"));
    sfence_all();
    FRAMES
        .lock()
        .as_mut()
        .expect("frame allocator")
        .free_contiguous(base, KERNEL_STACK_FRAMES)
        .unwrap_or_else(|e| panic!("free kernel stack {base:#x}: {e:?}"));
}

fn write_satp(satp: u64) {
    // SAFETY: every table passed here maps the kernel identically (shared root
    // slots), so execution continues at the same addresses.
    unsafe { core::arch::asm!("csrw satp, {}", "sfence.vma zero, zero", in(reg) satp) };
}

/// Switches to a process's address space. No ASIDs are used, so this flushes
/// the whole TLB.
pub fn activate(pt: &PageTable) {
    write_satp(pt.satp(0));
}

/// Switches back to the kernel's own page table.
pub fn activate_kernel() {
    let satp = KERNEL_PT
        .lock()
        .as_ref()
        .expect("kernel page table")
        .satp(0);
    write_satp(satp);
}

/// A fresh process page table sharing the kernel's root slots.
pub fn new_user_page_table() -> Option<PageTable> {
    let kpt = KERNEL_PT.lock();
    PageTable::new_sharing(&mut IdentityTables, kpt.as_ref()?, 0..USER_ROOT_SLOTS.start).ok()
}

pub fn map_user(pt: &mut PageTable, va: usize, pa: usize, flags: u64) -> Result<(), MapError> {
    assert!(
        flags & PTE_U != 0 && USER_ROOT_SLOTS.contains(&(va >> 30)),
        "not a user mapping"
    );
    pt.map(&mut IdentityTables, va, pa, flags)
}

/// Removes one user mapping and flushes the TLB. Returns the physical page;
/// the caller decides whether to free it.
pub fn unmap_user(pt: &mut PageTable, va: usize) -> Result<usize, MapError> {
    assert!(USER_ROOT_SLOTS.contains(&(va >> 30)), "not a user address");
    let pa = pt.unmap(&mut IdentityTables, va)?;
    sfence_all();
    Ok(pa)
}

pub fn translate_in(pt: &PageTable, va: usize) -> Option<(usize, u64)> {
    pt.translate(&mut IdentityTables, va)
}

/// Frees every user page, every user page-table page and the root. Shared
/// pages (device registers and DMA buffers, mapped with PTE_SHARED) belong
/// to kernel objects and are only unmapped.
pub fn destroy_user_page_table(mut pt: PageTable) {
    let mut frames = FRAMES.lock();
    let fa = frames.as_mut().expect("frame allocator");
    pt.teardown(&mut IdentityTables, USER_ROOT_SLOTS, |pa, _| {
        fa.free(pa)
            .unwrap_or_else(|e| panic!("free user frame {pa:#x}: {e:?}"))
    });
    fa.free(pt.root())
        .unwrap_or_else(|e| panic!("free root {:#x}: {e:?}", pt.root()));
    drop(frames);
    // Stale user translations for this ASID-less table must not survive.
    sfence_all();
}

/// Physically contiguous, zeroed frames for a device to access directly.
pub fn alloc_dma(pages: usize) -> Option<Region> {
    let base = FRAMES.lock().as_mut()?.alloc_contiguous(pages)?;
    // SAFETY: frames we now own, identity-mapped.
    unsafe { core::ptr::write_bytes(base as *mut u8, 0, pages * PAGE_SIZE) };
    Some(Region {
        base: base as u64,
        size: (pages * PAGE_SIZE) as u64,
    })
}

pub fn free_dma(r: Region) {
    FRAMES
        .lock()
        .as_mut()
        .expect("frame allocator")
        .free_contiguous(r.base as usize, r.size as usize / PAGE_SIZE)
        .unwrap_or_else(|e| panic!("free DMA memory {:#x}: {e:?}", r.base));
}

pub fn free_frame_count() -> usize {
    FRAMES.lock().as_ref().map_or(0, |fa| fa.free_count())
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
