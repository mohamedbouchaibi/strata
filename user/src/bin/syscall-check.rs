//! Checks that the kernel validates syscall arguments: bad pointers and
//! unknown syscall numbers return errors instead of faulting or succeeding.
#![no_std]
#![no_main]

use ulib::abi::{err, sys as nr, USER_BASE};
use ulib::sys::syscall;

ulib::entry!(main);

fn check(what: &str, got: isize, want: isize) -> bool {
    if got != want {
        ulib::println!("syscall-check: FAIL {}: got {}, want {}", what, got, want);
    }
    got == want
}

fn main() -> i32 {
    let msg = b"syscall-check: direct write\n";
    let w = nr::CONSOLE_WRITE;
    let stack_var = [0u8; 8];
    let mut ok = true;
    ok &= check(
        "valid write",
        syscall(w, msg.as_ptr() as usize, msg.len()),
        msg.len() as isize,
    );
    ok &= check("zero length", syscall(w, 0, 0), 0);
    ok &= check("kernel pointer", syscall(w, 0x8020_0000, 16), err::EFAULT);
    ok &= check("null pointer", syscall(w, 0, 1), err::EFAULT);
    ok &= check(
        "unmapped user page",
        syscall(w, USER_BASE + 0x1000_0000, 1),
        err::EFAULT,
    );
    ok &= check(
        "length wraps",
        syscall(w, msg.as_ptr() as usize, usize::MAX),
        err::EINVAL,
    );
    ok &= check(
        "past end of stack",
        syscall(w, stack_var.as_ptr() as usize, 64 * 1024),
        err::EFAULT,
    );
    ok &= check("unknown syscall", syscall(999, 0, 0), err::ENOSYS);
    ok &= check("yield", syscall(nr::YIELD, 0, 0), 0);
    if ok {
        ulib::println!("syscall-check: ok");
        0
    } else {
        1
    }
}
