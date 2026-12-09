//! Minimal SBI client (SBI v0.2+ calling convention).

use core::arch::asm;

const EXT_BASE: usize = 0x10;
const EXT_TIME: usize = 0x5449_4D45;
const EXT_SRST: usize = 0x5352_5354;

struct SbiRet {
    error: isize,
    value: usize,
}

fn call(eid: usize, fid: usize, arg0: usize, arg1: usize) -> SbiRet {
    let error: isize;
    let value: usize;
    // SAFETY: ecall into firmware. Per the SBI spec, only a0 and a1 are
    // modified; all other registers are preserved.
    unsafe {
        asm!(
            "ecall",
            inlateout("a0") arg0 => error,
            inlateout("a1") arg1 => value,
            in("a6") fid,
            in("a7") eid,
            options(nostack),
        );
    }
    SbiRet { error, value }
}

/// (major, minor) SBI specification version.
pub fn spec_version() -> (usize, usize) {
    let v = call(EXT_BASE, 0, 0, 0).value;
    ((v >> 24) & 0x7f, v & 0xff_ffff)
}

pub fn impl_id() -> usize {
    call(EXT_BASE, 1, 0, 0).value
}

pub fn impl_version() -> usize {
    call(EXT_BASE, 2, 0, 0).value
}

pub fn probe_extension(eid: usize) -> bool {
    call(EXT_BASE, 3, eid, 0).value != 0
}

pub fn has_time() -> bool {
    probe_extension(EXT_TIME)
}

pub fn has_srst() -> bool {
    probe_extension(EXT_SRST)
}

/// Programs the next supervisor timer interrupt and clears any pending one.
pub fn set_timer(stime: u64) {
    call(EXT_TIME, 0, stime as usize, 0);
}

/// Powers off the machine.
///
/// On failure the kernel first writes FINISHER_FAIL to QEMU virt's sifive_test
/// device, which makes QEMU exit with status 1. SBI SRST alone is not enough:
/// OpenSBI 1.8 on virt powers off through syscon-poweroff, which discards the
/// failure reason and exits 0. This is QEMU-virt specific; on other platforms
/// the address must come from the device tree (not yet parsed).
pub fn shutdown(failure: bool) -> ! {
    if failure {
        const SIFIVE_TEST: usize = 0x10_0000;
        const FINISHER_FAIL: u32 = 0x3333;
        const EXIT_CODE: u32 = 1;
        // SAFETY: QEMU virt maps the sifive_test device here and OpenSBI's
        // PMP grants S-mode write access. The write does not return on QEMU.
        unsafe {
            core::ptr::write_volatile(SIFIVE_TEST as *mut u32, FINISHER_FAIL | (EXIT_CODE << 16));
        }
    }
    const RESET_TYPE_SHUTDOWN: usize = 0;
    const REASON_NONE: usize = 0;
    const REASON_FAILURE: usize = 1;
    let reason = if failure { REASON_FAILURE } else { REASON_NONE };
    let ret = call(EXT_SRST, 0, RESET_TYPE_SHUTDOWN, reason);
    // Only reached if SRST is missing or refused.
    crate::console::print_emergency(format_args!(
        "sbi: shutdown failed (error {}), halting\n",
        ret.error
    ));
    loop {
        // SAFETY: wfi has no memory effects.
        unsafe { asm!("wfi") };
    }
}

pub fn impl_name(id: usize) -> &'static str {
    match id {
        0 => "BBL",
        1 => "OpenSBI",
        2 => "Xvisor",
        3 => "KVM",
        4 => "RustSBI",
        5 => "Diosix",
        _ => "unknown",
    }
}
