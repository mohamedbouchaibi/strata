//! Boot-time checks. They run on every boot; a failure panics, which the smoke
//! test observes as a nonzero exit.

use crate::{memory, println, timer, trap};
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;
use kcore::frame::FrameError;
use kcore::sv39::{PTE_R, PTE_U, PTE_W, PTE_X};

pub fn run() {
    breakpoint_round_trip();
    timer_interrupts();
    frames();
    page_permissions();
    heap();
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
    let timeout = timer::timebase_hz(); // 1 s

    let start_ticks = timer::ticks();
    let start = timer::now();
    timer::start();
    trap::enable_interrupts();
    while timer::ticks() - start_ticks < WANT {
        assert!(
            timer::now() - start < timeout,
            "timer interrupts not delivered"
        );
        // SAFETY: wfi waits for an interrupt; no memory effects.
        unsafe { core::arch::asm!("wfi") };
    }
    trap::disable_interrupts();
    timer::stop();
    let elapsed_us = (timer::now() - start) * 1_000_000 / timer::timebase_hz();
    println!(
        "selftest: {} timer interrupts in {} us",
        timer::ticks() - start_ticks,
        elapsed_us
    );
}

/// Distinct frames, double free detected, free count restored.
fn frames() {
    let mut guard = memory::FRAMES.lock();
    let fa = guard.as_mut().expect("frame allocator");
    let before = fa.free_count();
    let a = fa.alloc().expect("alloc frame");
    let b = fa.alloc().expect("alloc frame");
    assert_ne!(a, b);
    fa.free(a).unwrap();
    assert_eq!(fa.free(a), Err(FrameError::DoubleFree));
    fa.free(b).unwrap();
    assert_eq!(fa.free_count(), before);
    let k = memory::kernel_layout();
    assert_eq!(
        fa.free(k.start),
        Err(FrameError::NotManaged),
        "kernel frame freeable"
    );
    println!("selftest: frame allocator ok ({} free)", before);
}

static DATA_PROBE: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
static RODATA_PROBE: [u8; 16] = *b"rodata-probe....";

/// The kernel page table must enforce W^X on the image and leave the guard
/// page and firmware unmapped.
fn page_permissions() {
    let perms =
        |va: usize| memory::translate(va).map(|(_, pte)| pte & (PTE_R | PTE_W | PTE_X | PTE_U));
    let k = memory::kernel_layout();
    let text = page_permissions as *const () as usize;
    let rodata = core::hint::black_box(&RODATA_PROBE) as *const _ as usize;
    let data = &DATA_PROBE as *const _ as usize;
    let stack = &k as *const _ as usize;
    assert_eq!(perms(text), Some(PTE_R | PTE_X), "text");
    assert_eq!(perms(rodata), Some(PTE_R), "rodata");
    assert_eq!(perms(data), Some(PTE_R | PTE_W), "data");
    assert_eq!(perms(stack), Some(PTE_R | PTE_W), "stack");
    assert_eq!(perms(k.stack_guard), None, "stack guard is mapped");
    assert_eq!(perms(k.start - 0x1000), None, "firmware is mapped");
    assert_eq!(perms(0), None, "page 0 is mapped");
    // A store through the mapping actually works (D bit preset).
    DATA_PROBE.store(0xfeed, core::sync::atomic::Ordering::Relaxed);
    println!("selftest: page permissions ok (text r-x, rodata r--, data rw-, guard unmapped)");
}

/// Small, large and structured allocations, all returned afterwards.
fn heap() {
    let before = memory::heap_stats();
    {
        let v: Vec<u64> = (0..10_000).collect(); // 80 KB: frame-backed
        assert_eq!(v.iter().sum::<u64>(), 10_000 * 9_999 / 2);
        let mut m = BTreeMap::new();
        for i in 0..1000u32 {
            m.insert(i.wrapping_mul(2_654_435_761), Box::new(i));
        }
        assert_eq!(m.len(), 1000);
        assert_eq!(m.values().map(|b| **b as u64).sum::<u64>(), 999 * 1000 / 2);
        let mut s = String::new();
        write!(s, "{:?}", &v[..4]).unwrap();
        assert_eq!(s, "[0, 1, 2, 3]");
    }
    let after = memory::heap_stats();
    assert_eq!(after.small_live, before.small_live, "small blocks leaked");
    assert_eq!(
        after.large_live_frames, before.large_live_frames,
        "large frames leaked"
    );
    println!(
        "selftest: heap ok ({} class frames in use)",
        after.class_frames
    );
}

/// Deliberate failures, compiled in only for the smoke test's negative cases.
/// Each must end in a kernel panic with a specific cause.
pub fn run_negative() {
    #[cfg(feature = "selftest-panic")]
    panic!("deliberate panic (selftest-panic)");

    #[cfg(feature = "selftest-illegal-insn")]
    // SAFETY: intentionally executes an illegal instruction.
    unsafe {
        core::arch::asm!("unimp")
    };

    #[cfg(feature = "selftest-write-text")]
    // SAFETY: intentionally stores to kernel text, which is mapped R+X.
    unsafe {
        core::ptr::write_volatile(run_negative as *const () as *mut u8, 0)
    };

    #[cfg(feature = "selftest-exec-data")]
    {
        // `ret` encoded in a writable, non-executable static.
        static RET: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0x0000_8067);
        // SAFETY: intentionally jumps into a data page.
        let f: extern "C" fn() = unsafe { core::mem::transmute(&RET as *const _ as usize) };
        f();
    }

    #[cfg(feature = "selftest-unmapped-access")]
    // SAFETY: intentionally loads from an address the kernel does not map.
    unsafe {
        core::ptr::read_volatile(0x1000 as *const u64);
    }

    #[cfg(feature = "selftest-stack-overflow")]
    {
        #[inline(never)]
        fn recurse(n: usize) -> usize {
            let buf = core::hint::black_box([n as u8; 512]);
            if n == 0 {
                0
            } else {
                recurse(n - 1) + buf[n % 512] as usize
            }
        }
        recurse(core::hint::black_box(1_000_000));
    }
}
