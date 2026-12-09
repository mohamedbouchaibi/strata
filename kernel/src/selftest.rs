//! Boot-time checks of the trap path. These run on every boot; a failure
//! panics, which the smoke test observes as a nonzero exit.

use crate::{println, timer, trap};

pub fn run() {
    breakpoint_round_trip();
    timer_interrupts();
}

/// A synchronous trap must enter the handler, be recorded, and resume at the
/// following instruction with registers intact.
fn breakpoint_round_trip() {
    let before = trap::breakpoint_count();
    let canary: usize = 0x5157_5a7a;
    let mut out: usize;
    // SAFETY: ebreak traps to our handler, which advances sepc past it.
    unsafe {
        core::arch::asm!("mv {o}, {i}", "ebreak", i = in(reg) canary, o = out(reg) out);
    }
    // Keep `out` live across the trap so register restore is observable.
    out = core::hint::black_box(out);
    assert_eq!(
        trap::breakpoint_count(),
        before + 1,
        "breakpoint not recorded"
    );
    assert_eq!(out, canary, "register clobbered across trap");
    println!("selftest: breakpoint trap round-trip ok");
}

/// Supervisor timer interrupts must arrive and be acknowledged.
fn timer_interrupts() {
    const WANT: u64 = 3;
    const TIMEOUT: u64 = timer::TIMEBASE_HZ; // 1 s of timebase

    let start_ticks = timer::ticks();
    let start = timer::now();
    timer::start();
    trap::enable_interrupts();
    while timer::ticks() - start_ticks < WANT {
        assert!(
            timer::now() - start < TIMEOUT,
            "timer interrupts not delivered"
        );
        // SAFETY: wfi waits for an interrupt; no memory effects.
        unsafe { core::arch::asm!("wfi") };
    }
    trap::disable_interrupts();
    timer::stop();
    let elapsed_us = (timer::now() - start) * 1_000_000 / timer::TIMEBASE_HZ;
    println!(
        "selftest: {} timer interrupts in {} us",
        timer::ticks() - start_ticks,
        elapsed_us
    );
}

/// Deliberate failures, compiled in only for the smoke test's negative cases.
pub fn run_negative() {
    #[cfg(feature = "selftest-panic")]
    panic!("deliberate panic (selftest-panic)");

    #[cfg(feature = "selftest-illegal-insn")]
    // SAFETY: intentionally executes an illegal instruction to test the fault path.
    unsafe {
        core::arch::asm!("unimp")
    };
}
