//! Checks that the kernel validates syscall arguments: bad pointers, missing
//! or wrong capabilities and unknown syscall numbers return errors instead of
//! faulting or succeeding.
#![no_std]
#![no_main]

use ulib::abi::{err, initial_handle, sys as nr, STDOUT, USER_BASE};
use ulib::sys::syscall;

ulib::entry!(main);

/// Debug log capability (WRITE), from the kernel.
const LOG: usize = initial_handle(1);

fn check(what: &str, got: isize, want: isize) -> bool {
    if got != want {
        ulib::println!("syscall-check: FAIL {}: got {}, want {}", what, got, want);
    }
    got == want
}

fn main() -> i32 {
    let msg = b"syscall-check: direct write\n";
    let (p, n) = (msg.as_ptr() as usize, msg.len());
    let w = nr::CONSOLE_WRITE;
    let stack_var = [0u8; 8];
    let mut ok = true;
    ok &= check("valid write", syscall(w, LOG, p, n), n as isize);
    ok &= check("zero length", syscall(w, LOG, 0, 0), 0);
    ok &= check(
        "kernel pointer",
        syscall(w, LOG, 0x8020_0000, 16),
        err::EFAULT,
    );
    ok &= check("null pointer", syscall(w, LOG, 0, 1), err::EFAULT);
    ok &= check(
        "unmapped user page",
        syscall(w, LOG, USER_BASE + 0x1000_0000, 1),
        err::EFAULT,
    );
    ok &= check("length wraps", syscall(w, LOG, p, usize::MAX), err::EINVAL);
    ok &= check(
        "past end of stack",
        syscall(w, LOG, stack_var.as_ptr() as usize, 64 * 1024),
        err::EFAULT,
    );
    ok &= check("no capability", syscall(w, 0, p, n), err::EBADH);
    ok &= check(
        "endpoint instead of log",
        syscall(w, STDOUT, p, n),
        err::EKIND,
    );
    ok &= check("unknown syscall", syscall(999, 0, 0, 0), err::ENOSYS);
    ok &= check("yield", syscall(nr::YIELD, 0, 0, 0), 0);
    if ok {
        ulib::println!("syscall-check: ok");
        0
    } else {
        1
    }
}
