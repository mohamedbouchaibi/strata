//! Minimal SBI client (SBI v0.2+ calling convention).

use core::arch::asm;
use core::sync::atomic::{AtomicUsize, Ordering};

const EXT_BASE: usize = 0x10;
const EXT_TIME: usize = 0x5449_4D45;
const EXT_SRST: usize = 0x5352_5354;
const EXT_DBCN: usize = 0x4442_434E;
/// Legacy console_putchar (SBI v0.1), still provided by OpenSBI.
const EXT_LEGACY_PUTCHAR: usize = 0x01;

const CONSOLE_UNKNOWN: usize = 0;
const CONSOLE_DBCN: usize = 1;
const CONSOLE_LEGACY: usize = 2;
const CONSOLE_NONE: usize = 3;

/// Which firmware console exists, probed on first use.
static CONSOLE: AtomicUsize = AtomicUsize::new(CONSOLE_UNKNOWN);

/// Base of QEMU's sifive_test device, from the device tree; 0 if absent.
static TEST_DEVICE: AtomicUsize = AtomicUsize::new(0);

pub fn set_test_device(base: usize) {
    TEST_DEVICE.store(base, Ordering::Relaxed);
}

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

fn console_kind() -> usize {
    let k = CONSOLE.load(Ordering::Relaxed);
    if k != CONSOLE_UNKNOWN {
        return k;
    }
    let k = if probe_extension(EXT_DBCN) {
        CONSOLE_DBCN
    } else if probe_extension(EXT_LEGACY_PUTCHAR) {
        CONSOLE_LEGACY
    } else {
        CONSOLE_NONE
    };
    CONSOLE.store(k, Ordering::Relaxed);
    k
}

/// Whether the firmware offers a console the kernel can write to.
pub fn has_console() -> bool {
    console_kind() != CONSOLE_NONE
}

pub fn console_name() -> &'static str {
    match console_kind() {
        CONSOLE_DBCN => "debug console (DBCN)",
        CONSOLE_LEGACY => "legacy console_putchar",
        _ => "none",
    }
}

/// Writes one byte to the firmware console: the debug console extension
/// (DBCN, SBI 2.0+) if present, else the legacy console_putchar, for
/// firmware without DBCN. Dropped if neither exists.
/// Used before the UART is known and while a user-space driver owns it.
pub fn debug_console_write_byte(b: u8) {
    match console_kind() {
        CONSOLE_DBCN => {
            call(EXT_DBCN, 2, b as usize, 0);
        }
        CONSOLE_LEGACY => {
            call(EXT_LEGACY_PUTCHAR, 0, b as usize, 0);
        }
        _ => {}
    }
}

/// Programs the next supervisor timer interrupt and clears any pending one.
pub fn set_timer(stime: u64) {
    call(EXT_TIME, 0, stime as usize, 0);
}

/// Powers off the machine.
///
/// On failure the kernel first writes FINISHER_FAIL to QEMU's sifive_test
/// device (if the device tree has one), which makes QEMU exit with status 1.
/// SBI SRST alone is not enough: OpenSBI 1.8 on virt powers off through
/// syscon-poweroff, which discards the failure reason and exits 0.
pub fn shutdown(failure: bool) -> ! {
    let test = TEST_DEVICE.load(Ordering::Relaxed);
    if failure && test != 0 {
        const FINISHER_FAIL: u32 = 0x3333;
        const EXIT_CODE: u32 = 1;
        // SAFETY: the device tree places a sifive,test0 device here; it is
        // identity-mapped (or paging is off).
        unsafe {
            core::ptr::write_volatile(test as *mut u32, FINISHER_FAIL | (EXIT_CODE << 16));
        }
        // QEMU turns the write into an asynchronous shutdown request and the
        // hart keeps running until it is handled. Going straight on to SRST
        // would let OpenSBI's poweroff (a FINISHER_PASS write) replace the
        // exit code with 0, so wait up to a second for the machine to stop.
        let deadline = crate::timer::now() + crate::timer::timebase_hz();
        while crate::timer::now() < deadline {
            core::hint::spin_loop();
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
