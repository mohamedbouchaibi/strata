//! Console output: a polled NS16550A UART once its address is known from the
//! device tree, the SBI debug console before that.

use core::fmt::{self, Write};
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicUsize, Ordering};

static UART_BASE: AtomicUsize = AtomicUsize::new(0);

pub fn set_uart(base: usize) {
    UART_BASE.store(base, Ordering::Relaxed);
}

const REG_THR: usize = 0;
const REG_LSR: usize = 5;
const LSR_THR_EMPTY: u8 = 1 << 5;

struct Uart;

impl Uart {
    fn put_byte(&mut self, b: u8) {
        let base = UART_BASE.load(Ordering::Relaxed);
        if base == 0 {
            crate::sbi::debug_console_write_byte(b);
            return;
        }
        // SAFETY: base is the ns16550a MMIO region from the device tree; it is
        // identity-mapped (or paging is off). Byte-wide accesses are valid.
        unsafe {
            while read_volatile((base + REG_LSR) as *const u8) & LSR_THR_EMPTY == 0 {}
            write_volatile((base + REG_THR) as *mut u8, b);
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

static LOCK: crate::sync::IrqSpinLock<()> = crate::sync::IrqSpinLock::new(());

/// Exclusive access to the console for a multi-part write.
pub struct Console {
    _guard: crate::sync::Guard<'static, ()>,
}

impl Console {
    /// Writes raw bytes, translating `\n` to `\r\n`.
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            if b == b'\n' {
                Uart.put_byte(b'\r');
            }
            Uart.put_byte(b);
        }
    }
}

pub fn lock() -> Console {
    Console {
        _guard: LOCK.lock(),
    }
}

/// Prints with the console lock held and supervisor interrupts masked, so a
/// trap handler can never spin on a lock held by the code it interrupted.
pub fn print(args: fmt::Arguments) {
    let _guard = LOCK.lock();
    let _ = Uart.write_fmt(args);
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
