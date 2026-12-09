//! Supervisor timer via SBI TIME.
//!
//! The timebase is fixed at QEMU virt's 10 MHz. It should come from the device
//! tree (/cpus/timebase-frequency); that is deferred until DTB parsing exists.

use core::arch::asm;
use core::sync::atomic::{AtomicU64, Ordering};

pub const TIMEBASE_HZ: u64 = 10_000_000;
const TICK_INTERVAL: u64 = TIMEBASE_HZ / 100; // 10 ms
const SIE_STIE: usize = 1 << 5;

static TICKS: AtomicU64 = AtomicU64::new(0);

pub fn now() -> u64 {
    let t: u64;
    // SAFETY: reading the time CSR has no side effects.
    unsafe { asm!("rdtime {}", out(reg) t) };
    t
}

pub fn ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}

/// Arms the periodic tick and unmasks the supervisor timer interrupt.
/// Global interrupt enable (sstatus.SIE) is left to the caller.
pub fn start() {
    crate::sbi::set_timer(now() + TICK_INTERVAL);
    // SAFETY: enabling STIE only affects timer interrupt delivery.
    unsafe { asm!("csrs sie, {}", in(reg) SIE_STIE) };
}

pub fn stop() {
    // SAFETY: masking STIE only affects timer interrupt delivery.
    unsafe { asm!("csrc sie, {}", in(reg) SIE_STIE) };
    crate::sbi::set_timer(u64::MAX);
}

pub(crate) fn on_interrupt() {
    TICKS.fetch_add(1, Ordering::Relaxed);
    crate::sbi::set_timer(now() + TICK_INTERVAL);
}
