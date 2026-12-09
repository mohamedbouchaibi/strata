//! Polled NS16550A UART output on QEMU virt.
//!
//! The UART base address is fixed for QEMU virt. It is not yet read from the
//! device tree; see ROADMAP.md (Phase 2).

use core::fmt::{self, Write};
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicBool, Ordering};

const UART0_BASE: usize = 0x1000_0000;
const REG_THR: usize = 0;
const REG_LSR: usize = 5;
const LSR_THR_EMPTY: u8 = 1 << 5;

struct Uart;

impl Uart {
    fn put_byte(&mut self, b: u8) {
        // SAFETY: UART0_BASE is the MMIO address of the NS16550A on QEMU virt,
        // identity-mapped while paging is off. Byte-wide accesses are valid.
        unsafe {
            while read_volatile((UART0_BASE + REG_LSR) as *const u8) & LSR_THR_EMPTY == 0 {}
            write_volatile((UART0_BASE + REG_THR) as *mut u8, b);
        }
    }
}

impl Write for Uart {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for b in s.bytes() {
            if b == b'\n' {
                self.put_byte(b'\r');
            }
            self.put_byte(b);
        }
        Ok(())
    }
}

static LOCK: AtomicBool = AtomicBool::new(false);

/// Prints with the console lock held and supervisor interrupts masked, so a
/// trap handler can never spin on a lock held by the code it interrupted.
pub fn print(args: fmt::Arguments) {
    let was_enabled = crate::trap::disable_interrupts();
    while LOCK
        .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        core::hint::spin_loop();
    }
    let _ = Uart.write_fmt(args);
    LOCK.store(false, Ordering::Release);
    crate::trap::restore_interrupts(was_enabled);
}

/// Lock-free output for the panic path. May interleave with other output,
/// which is acceptable when the kernel is about to stop.
pub fn print_emergency(args: fmt::Arguments) {
    let _ = Uart.write_fmt(args);
}

#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => { $crate::console::print(format_args!($($arg)*)) };
}

#[macro_export]
macro_rules! println {
    () => { $crate::print!("\n") };
    ($($arg:tt)*) => { $crate::console::print(format_args!("{}\n", format_args!($($arg)*))) };
}
