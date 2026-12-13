//! Supervisor trap handling.
//!
//! Policy in Phase 1: breakpoints are counted and skipped, supervisor timer
//! interrupts are delivered to `timer`, everything else is a kernel fault and
//! panics with the trap cause.

use core::arch::asm;
use core::sync::atomic::{AtomicUsize, Ordering};

#[repr(C)]
pub struct TrapFrame {
    /// x0..x31. x0 is never written; x2 holds the stack pointer before the trap.
    pub regs: [usize; 32],
    pub sstatus: usize,
    pub sepc: usize,
}

const _: () = assert!(core::mem::size_of::<TrapFrame>() == 272);

const SSTATUS_SIE: usize = 1 << 1;
const INTERRUPT_BIT: usize = 1 << 63;
const IRQ_S_TIMER: usize = 5;
const IRQ_S_EXTERNAL: usize = 9;
const EXC_BREAKPOINT: usize = 3;

static BREAKPOINTS: AtomicUsize = AtomicUsize::new(0);

extern "C" {
    fn __trap_entry();
}

pub fn init() {
    let entry = __trap_entry as *const () as usize;
    assert!(entry & 0b11 == 0, "stvec must be 4-byte aligned");
    // SAFETY: installs our handler in direct mode (low bits 00).
    unsafe { asm!("csrw stvec, {}", in(reg) entry) };
}

pub fn breakpoint_count() -> usize {
    BREAKPOINTS.load(Ordering::Relaxed)
}

/// Clears sstatus.SIE and returns whether it was set.
pub fn disable_interrupts() -> bool {
    let prev: usize;
    // SAFETY: atomic read-and-clear of SIE; no memory effects.
    unsafe { asm!("csrrc {}, sstatus, {}", out(reg) prev, in(reg) SSTATUS_SIE) };
    prev & SSTATUS_SIE != 0
}

pub fn restore_interrupts(enabled: bool) {
    if enabled {
        enable_interrupts();
    }
}

pub fn enable_interrupts() {
    // SAFETY: sets SIE; handlers are installed before this is first called.
    unsafe { asm!("csrs sstatus, {}", in(reg) SSTATUS_SIE) };
}

/// Length in bytes of the instruction at `pc` (2 if compressed, else 4).
fn insn_len(pc: usize) -> usize {
    // SAFETY: pc is sepc of a synchronous trap from kernel code, so it points
    // at a mapped, 2-byte-aligned instruction in .text.
    let low = unsafe { core::ptr::read_volatile(pc as *const u16) };
    if low & 0b11 == 0b11 {
        4
    } else {
        2
    }
}

#[no_mangle]
extern "C" fn trap_handler(frame: &mut TrapFrame) {
    let scause: usize;
    let stval: usize;
    // SAFETY: reading trap CSRs has no side effects.
    unsafe {
        asm!("csrr {}, scause", out(reg) scause);
        asm!("csrr {}, stval", out(reg) stval);
    }
    let code = scause & !INTERRUPT_BIT;

    if scause & INTERRUPT_BIT != 0 {
        match code {
            IRQ_S_TIMER => crate::timer::on_interrupt(),
            // Only taken while the scheduler idles with interrupts enabled.
            IRQ_S_EXTERNAL => crate::process::external_interrupt(),
            _ => panic!("unexpected interrupt {} (scause={:#x})", code, scause),
        }
    } else {
        match code {
            EXC_BREAKPOINT => {
                BREAKPOINTS.fetch_add(1, Ordering::Relaxed);
                frame.sepc += insn_len(frame.sepc);
            }
            _ => panic!(
                "kernel fault: {} (scause={:#x}) sepc={:#x} stval={:#x}",
                exception_name(code),
                scause,
                frame.sepc,
                stval
            ),
        }
    }
}

/// Entered from trap.s on the emergency stack when a trap arrives with the
/// stack pointer in or just above a guard page.
#[no_mangle]
extern "C" fn kernel_stack_overflow(sepc: usize, stval: usize, sp: usize) -> ! {
    panic!(
        "kernel stack overflow: sepc={:#x} stval={:#x} sp={:#x}",
        sepc, stval, sp
    );
}

pub fn exception_name(code: usize) -> &'static str {
    match code {
        0 => "instruction address misaligned",
        1 => "instruction access fault",
        2 => "illegal instruction",
        3 => "breakpoint",
        4 => "load address misaligned",
        5 => "load access fault",
        6 => "store/AMO address misaligned",
        7 => "store/AMO access fault",
        8 => "environment call from U-mode",
        9 => "environment call from S-mode",
        12 => "instruction page fault",
        13 => "load page fault",
        15 => "store/AMO page fault",
        _ => "reserved or unknown exception",
    }
}
