//! Minimal user runtime: syscall wrappers, console printing, entry point and
//! panic handler. Programs use `ulib::entry!(main)` and return an exit code.

#![no_std]

use core::fmt::{self, Write};
pub use kcore::abi;

pub mod sys {
    use core::arch::asm;
    use kcore::abi::sys;

    #[inline(always)]
    pub fn syscall(n: usize, a0: usize, a1: usize) -> isize {
        let ret: isize;
        // SAFETY: ecall into the kernel; it preserves all registers but a0.
        unsafe {
            asm!("ecall", inlateout("a0") a0 as isize => ret, in("a1") a1, in("a7") n, options(nostack));
        }
        ret
    }

    pub fn exit(code: i32) -> ! {
        syscall(sys::EXIT, code as usize, 0);
        unreachable!("exit returned");
    }

    pub fn console_write(buf: &[u8]) -> isize {
        syscall(sys::CONSOLE_WRITE, buf.as_ptr() as usize, buf.len())
    }

    pub fn yield_now() {
        syscall(sys::YIELD, 0, 0);
    }

    pub fn getpid() -> usize {
        syscall(sys::GETPID, 0, 0) as usize
    }

    pub fn clock_us() -> u64 {
        syscall(sys::CLOCK_US, 0, 0) as u64
    }
}

/// Formats into a fixed buffer and writes it with one syscall, so a line from
/// one process is not interleaved with another's. Longer output is split.
pub struct LineWriter {
    buf: [u8; 256],
    len: usize,
}

impl LineWriter {
    pub const fn new() -> Self {
        LineWriter {
            buf: [0; 256],
            len: 0,
        }
    }
    pub fn flush(&mut self) {
        if self.len > 0 {
            sys::console_write(&self.buf[..self.len]);
            self.len = 0;
        }
    }
}

impl Default for LineWriter {
    fn default() -> Self {
        Self::new()
    }
}

impl Write for LineWriter {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for &b in s.as_bytes() {
            if self.len == self.buf.len() {
                self.flush();
            }
            self.buf[self.len] = b;
            self.len += 1;
        }
        Ok(())
    }
}

pub fn print(args: fmt::Arguments) {
    let mut w = LineWriter::new();
    let _ = w.write_fmt(args);
    w.flush();
}

#[macro_export]
macro_rules! println {
    ($($arg:tt)*) => { $crate::print(format_args!("{}\n", format_args!($($arg)*))) };
}

/// Defines the program entry point. `main` returns the exit code.
#[macro_export]
macro_rules! entry {
    ($main:path) => {
        #[no_mangle]
        pub extern "C" fn _start() -> ! {
            let main: fn() -> i32 = $main;
            $crate::sys::exit(main())
        }
    };
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    print(format_args!("panic: {}\n", info));
    sys::exit(101)
}
