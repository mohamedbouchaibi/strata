//! Console output: a polled NS16550A UART once its address is known from the
//! device tree, the SBI debug console before that and after a user-space
//! driver has taken over the UART.
//!
//! While the user-space driver owns the UART, kernel output is held in a
//! buffer and written only when the scheduler knows the driver is not in the
//! middle of writing (see `flush`), so lines from the two never interleave.
//! If the buffer fills, further kernel output is dropped and counted.

use core::fmt::{self, Write};
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

static UART_BASE: AtomicUsize = AtomicUsize::new(0);
static DEFER: AtomicBool = AtomicBool::new(false);

pub fn set_uart(base: usize) {
    UART_BASE.store(base, Ordering::Relaxed);
}

/// Hands the UART to a user-space driver: from now on kernel output is held
/// back (see the module documentation) and written through the firmware's
/// console.
///
/// If the firmware has no console, the kernel keeps writing the UART itself.
/// That is safe for the same reason the buffering is: held-back output is
/// only written while the driver is blocked.
pub fn defer_to_user_driver() {
    if crate::sbi::has_console() {
        UART_BASE.store(0, Ordering::Relaxed);
    }
    DEFER.store(true, Ordering::Relaxed);
}

/// Called once the user-space driver has stopped: writes what is held back
/// and goes back to writing immediately (through the firmware).
pub fn end_deferral() {
    let mut p = LOCK.lock();
    DEFER.store(false, Ordering::Relaxed);
    flush_locked(&mut p);
}

/// Writes held-back kernel output. The scheduler calls this only while the
/// user-space driver is blocked in a system call, i.e. between its writes.
pub fn flush() {
    flush_locked(&mut LOCK.lock());
}

fn flush_locked(p: &mut Pending) {
    for &b in &p.buf[..p.len] {
        Uart.put_byte(b);
    }
    p.len = 0;
    if p.lost > 0 {
        let lost = core::mem::take(&mut p.lost);
        let _ = write!(Uart, "[console: {lost} bytes of kernel output lost]\r\n");
    }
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

struct Pending {
    buf: [u8; 8192],
    len: usize,
    lost: usize,
}

static LOCK: crate::sync::IrqSpinLock<Pending> = crate::sync::IrqSpinLock::new(Pending {
    buf: [0; 8192],
    len: 0,
    lost: 0,
});

/// Output with the lock held: straight to the device, or into the buffer
/// while deferring.
struct Out<'a>(&'a mut Pending);

impl Out<'_> {
    fn byte(&mut self, b: u8) {
        if !DEFER.load(Ordering::Relaxed) {
            Uart.put_byte(b);
        } else if self.0.len < self.0.buf.len() {
            self.0.buf[self.0.len] = b;
            self.0.len += 1;
        } else {
            self.0.lost += 1;
        }
    }

    fn bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            if b == b'\n' {
                self.byte(b'\r');
            }
            self.byte(b);
        }
    }
}

impl Write for Out<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.bytes(s.as_bytes());
        Ok(())
    }
}

/// Exclusive access to the console for a multi-part write.
pub struct Console {
    guard: crate::sync::Guard<'static, Pending>,
}

impl Console {
    /// Writes raw bytes, translating `\n` to `\r\n`.
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        Out(&mut self.guard).bytes(bytes);
    }
}

pub fn lock() -> Console {
    Console { guard: LOCK.lock() }
}

/// Prints with the console lock held and supervisor interrupts masked, so a
/// trap handler can never spin on a lock held by the code it interrupted.
pub fn print(args: fmt::Arguments) {
    let _ = Out(&mut LOCK.lock()).write_fmt(args);
}

/// Output for the panic path: stops deferring, writes any held-back output
/// if the lock is free, then writes without the lock. May interleave with
/// other output, which is acceptable when the kernel is about to stop.
pub fn print_emergency(args: fmt::Arguments) {
    DEFER.store(false, Ordering::Relaxed);
    if let Some(mut p) = LOCK.try_lock() {
        flush_locked(&mut p);
    }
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
