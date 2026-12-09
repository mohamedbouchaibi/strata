//! Supervisor timer via SBI TIME.
//!
//! The timebase frequency comes from the device tree.

use core::arch::asm;
use core::sync::atomic::{AtomicU64, Ordering};

const TICKS_PER_SECOND: u64 = 100;
const SIE_STIE: usize = 1 << 5;

static TICKS: AtomicU64 = AtomicU64::new(0);
static TIMEBASE_HZ: AtomicU64 = AtomicU64::new(0);

pub fn set_timebase(hz: u64) {
    assert!(hz >= TICKS_PER_SECOND, "implausible timebase {hz} Hz");
    TIMEBASE_HZ.store(hz, Ordering::Relaxed);
}

pub fn timebase_hz() -> u64 {
    TIMEBASE_HZ.load(Ordering::Relaxed)
}

fn tick_interval() -> u64 {
    timebase_hz() / TICKS_PER_SECOND
}

pub fn now() -> u64 {
    let t: u64;
    // SAFETY: reading the time CSR has no side effects.
    unsafe { asm!("rdtime {}", out(reg) t) };
    t
}

/// Microseconds since the time CSR started counting (machine reset).
pub fn uptime_us() -> u64 {
    (now() as u128 * 1_000_000 / timebase_hz() as u128) as u64
}

pub fn ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}

/// Arms the periodic tick and unmasks the supervisor timer interrupt.
/// Global interrupt enable (sstatus.SIE) is left to the caller.
pub fn start() {
    crate::sbi::set_timer(now() + tick_interval());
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
    crate::sbi::set_timer(now() + tick_interval());
}
