//! Platform-level interrupt controller (SiFive PLIC as on QEMU virt).
//!
//! The base address comes from the device tree. The context number for hart
//! 0's supervisor mode is 1 on QEMU virt; it is not yet derived from the
//! tree's `interrupts-extended` property.

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicUsize, Ordering};

static BASE: AtomicUsize = AtomicUsize::new(0);
const CONTEXT: usize = 1;

fn reg(off: usize) -> *mut u32 {
    let base = BASE.load(Ordering::Relaxed);
    assert!(base != 0, "PLIC not initialised");
    (base + off) as *mut u32
}

fn enable_reg(irq: u32) -> *mut u32 {
    reg(0x2000 + 0x80 * CONTEXT + 4 * (irq as usize / 32))
}

fn claim_reg() -> *mut u32 {
    reg(0x20_0004 + 0x1000 * CONTEXT)
}

pub fn init(base: usize) {
    BASE.store(base, Ordering::Relaxed);
    // SAFETY: PLIC MMIO, mapped in the kernel page table.
    unsafe { write_volatile(reg(0x20_0000 + 0x1000 * CONTEXT), 0) }; // threshold
                                                                     // SAFETY: SEIE only affects external interrupt delivery; the kernel runs
                                                                     // with SIE clear, so they arrive in user mode or while idling.
    unsafe { core::arch::asm!("csrs sie, {}", in(reg) 1usize << 9) };
}

/// Gives `irq` a non-zero priority so it can be delivered once enabled.
pub fn set_priority(irq: u32, prio: u32) {
    // SAFETY: as above.
    unsafe { write_volatile(reg(4 * irq as usize), prio) };
}

pub fn enable(irq: u32) {
    // SAFETY: as above. Single hart, interrupts off: read-modify-write is safe.
    unsafe {
        let r = enable_reg(irq);
        write_volatile(r, read_volatile(r) | 1 << (irq % 32));
    }
}

pub fn disable(irq: u32) {
    // SAFETY: as above.
    unsafe {
        let r = enable_reg(irq);
        write_volatile(r, read_volatile(r) & !(1 << (irq % 32)));
    }
}

/// Highest-priority pending interrupt, or 0 if none.
pub fn claim() -> u32 {
    // SAFETY: as above.
    unsafe { read_volatile(claim_reg()) }
}

pub fn complete(irq: u32) {
    // SAFETY: as above.
    unsafe { write_volatile(claim_reg(), irq) };
}
