//! Minimal user runtime: syscall wrappers, console printing, entry point and
//! panic handler. Programs use `ulib::entry!(main)` and return an exit code.
//!
//! `println!` sends each line as one message to the console service through
//! the STDOUT capability (initial handle 0).

#![no_std]

use core::fmt::{self, Write};
pub use kcore::abi;

/// The console service's message protocol. The first byte selects the
/// operation.
pub mod console {
    /// `WRITE` followed by bytes to print.
    pub const WRITE: u8 = b'W';
    /// `READ_LINE` with a capability attached: the next input line is sent
    /// back on that capability, which the console then deletes.
    pub const READ_LINE: u8 = b'R';
}

pub mod sys {
    use core::arch::asm;
    use kcore::abi::sys;

    /// Raw system call: six arguments in a0..a5, results from a0..a4.
    #[inline(always)]
    pub fn syscall6(n: usize, a: [usize; 6]) -> [usize; 5] {
        let (r0, r1, r2, r3, r4);
        // SAFETY: ecall into the kernel, which preserves every register
        // except the results in a0..a4. Memory reachable from the arguments
        // may be read or written (no `nomem`).
        unsafe {
            asm!("ecall",
                inlateout("a0") a[0] => r0,
                inlateout("a1") a[1] => r1,
                inlateout("a2") a[2] => r2,
                inlateout("a3") a[3] => r3,
                inlateout("a4") a[4] => r4,
                in("a5") a[5],
                in("a7") n,
                options(nostack));
        }
        [r0, r1, r2, r3, r4]
    }

    pub fn syscall5(n: usize, a: [usize; 5]) -> [usize; 5] {
        syscall6(n, [a[0], a[1], a[2], a[3], a[4], 0])
    }

    pub fn syscall(n: usize, a0: usize, a1: usize, a2: usize) -> isize {
        syscall6(n, [a0, a1, a2, 0, 0, 0])[0] as isize
    }

    fn res(v: usize) -> Result<usize, isize> {
        if (v as isize) < 0 {
            Err(v as isize)
        } else {
            Ok(v)
        }
    }

    pub fn exit(code: i32) -> ! {
        syscall(sys::EXIT, code as usize, 0, 0);
        unreachable!("exit returned");
    }

    /// Writes straight to the kernel's debug console. Needs a DebugLog
    /// capability with WRITE.
    pub fn console_write(log: usize, buf: &[u8]) -> isize {
        syscall(sys::CONSOLE_WRITE, log, buf.as_ptr() as usize, buf.len())
    }

    pub fn yield_now() {
        syscall(sys::YIELD, 0, 0, 0);
    }

    pub fn getpid() -> usize {
        syscall(sys::GETPID, 0, 0, 0) as usize
    }

    pub fn clock_us() -> u64 {
        syscall(sys::CLOCK_US, 0, 0, 0) as u64
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct CapInfo {
        pub kind: usize,
        pub rights: usize,
        pub badge: u64,
    }

    pub fn cap_info(h: usize) -> Result<CapInfo, isize> {
        let r = syscall5(sys::CAP_INFO, [h, 0, 0, 0, 0]);
        res(r[0]).map(|kind| CapInfo {
            kind,
            rights: r[1],
            badge: r[2] as u64,
        })
    }

    /// Size in bytes of the region behind a device-memory capability.
    pub fn device_size(h: usize) -> Result<usize, isize> {
        let r = syscall5(sys::CAP_INFO, [h, 0, 0, 0, 0]);
        res(r[0]).map(|_| r[3])
    }

    /// New capability in the caller's table with `rights` (a subset) and,
    /// if the source is unbadged, `badge` (0 keeps the source's badge).
    pub fn cap_derive(h: usize, rights: usize, badge: u64) -> Result<usize, isize> {
        res(syscall(sys::CAP_DERIVE, h, rights, badge as usize) as usize)
    }

    pub fn cap_delete(h: usize) -> isize {
        syscall(sys::CAP_DELETE, h, 0, 0)
    }

    /// Deletes every capability derived from `h`; returns how many.
    pub fn cap_revoke(h: usize) -> isize {
        syscall(sys::CAP_REVOKE, h, 0, 0)
    }

    /// Sends `buf` (and capability `cap`, or 0) on endpoint `ep`. Blocks
    /// until a receiver takes it. Flags: `abi::SEND_MOVE`.
    pub fn send(ep: usize, buf: &[u8], cap: usize, flags: usize) -> isize {
        syscall5(
            sys::SEND,
            [ep, buf.as_ptr() as usize, buf.len(), cap, flags],
        )[0] as isize
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Msg {
        /// Bytes delivered (0 for a notification).
        pub len: usize,
        /// The sender's badge, or the notification bits.
        pub badge: u64,
        /// Received capability handle, or 0.
        pub cap: usize,
        /// `abi::RECV_MESSAGE` or `abi::RECV_NOTIFICATION`.
        pub kind: usize,
        /// Reply capability if the sender used `call`, else 0. Sending on
        /// it answers the call; delete it to refuse (the caller gets EPIPE).
        pub reply: usize,
    }

    pub fn recv(ep: usize, buf: &mut [u8]) -> Result<Msg, isize> {
        let r = syscall5(sys::RECV, [ep, buf.as_mut_ptr() as usize, buf.len(), 0, 0]);
        res(r[0]).map(|len| Msg {
            len,
            badge: r[1] as u64,
            cap: r[2],
            kind: r[3],
            reply: r[4],
        })
    }

    /// Sends `buf[..len]` (and `cap`) on `ep` and waits for the answer,
    /// which overwrites `buf`. Returns the answer's length and capability.
    pub fn call(
        ep: usize,
        buf: &mut [u8],
        len: usize,
        cap: usize,
        flags: usize,
    ) -> Result<Msg, isize> {
        assert!(len <= buf.len(), "call: message longer than its buffer");
        let r = syscall6(
            sys::CALL,
            [ep, buf.as_mut_ptr() as usize, len, cap, flags, buf.len()],
        );
        res(r[0]).map(|len| Msg {
            len,
            badge: r[1] as u64,
            cap: r[2],
            kind: r[3],
            reply: 0,
        })
    }

    pub fn notify_signal(n: usize, bits: u64) -> isize {
        syscall(sys::NOTIFY_SIGNAL, n, bits as usize, 0)
    }

    pub fn notify_wait(n: usize) -> Result<u64, isize> {
        res(syscall(sys::NOTIFY_WAIT, n, 0, 0) as usize).map(|b| b as u64)
    }

    pub fn notify_bind(n: usize) -> isize {
        syscall(sys::NOTIFY_BIND, n, 0, 0)
    }

    pub fn irq_ack(irq: usize) -> isize {
        syscall(sys::IRQ_ACK, irq, 0, 0)
    }

    /// Maps device memory at `va`; returns its physical address.
    pub fn map_device(dev: usize, va: usize) -> Result<usize, isize> {
        res(syscall(sys::MAP_DEVICE, dev, va, 0) as usize)
    }
}

/// Formats into a fixed buffer and sends it to the console as one message,
/// so a line from one process is not interleaved with another's. Longer
/// output is split.
pub struct LineWriter {
    buf: [u8; abi::IPC_MAX],
    len: usize,
}

impl LineWriter {
    pub const fn new() -> Self {
        let mut buf = [0; abi::IPC_MAX];
        buf[0] = console::WRITE;
        LineWriter { buf, len: 1 }
    }
    pub fn flush(&mut self) {
        if self.len > 1 {
            sys::send(abi::STDOUT, &self.buf[..self.len], 0, 0);
            self.len = 1;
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
