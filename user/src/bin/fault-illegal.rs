//! Reads a supervisor CSR from user mode: an illegal instruction.
#![no_std]
#![no_main]

ulib::entry!(main);

fn main() -> i32 {
    let v: usize;
    // SAFETY: deliberately privileged; the expected outcome is a trap.
    unsafe { core::arch::asm!("csrr {}, sstatus", out(reg) v) };
    ulib::println!("fault-illegal: read sstatus {:#x} (isolation broken)", v);
    0
}
