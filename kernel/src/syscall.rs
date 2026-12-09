//! System call dispatch. ABI: docs/abi.md and kcore::abi.
//!
//! User memory is never dereferenced through user virtual addresses. Buffers
//! are validated page by page against the process's page table (present, U,
//! R) and then read through the kernel's identity map of the backing frames.
//! Validation happens before any output, so a bad buffer writes nothing.

use crate::process::{Process, UserContext};
use crate::{console, memory, timer};
use kcore::abi::{err, sys, CONSOLE_WRITE_MAX, USER_BASE, USER_TOP};
use kcore::sv39::{PTE_R, PTE_U};
use kcore::{align_down, PAGE_SIZE};

pub enum Outcome {
    Return(isize),
    Yield,
    Exit(i32),
}

pub fn dispatch(p: &Process, ctx: &UserContext) -> Outcome {
    let (a0, a1, n) = (ctx.regs[10], ctx.regs[11], ctx.regs[17]);
    match n {
        sys::EXIT => Outcome::Exit(a0 as i32),
        sys::CONSOLE_WRITE => Outcome::Return(console_write(p, a0, a1)),
        sys::YIELD => Outcome::Yield,
        sys::GETPID => Outcome::Return(p.pid as isize),
        sys::CLOCK_US => Outcome::Return(timer::uptime_us() as isize),
        _ => Outcome::Return(err::ENOSYS),
    }
}

/// Physical address of each user page in `[ptr, ptr + len)`, after checking
/// every page is mapped user-readable. `len` must be nonzero.
fn validate_user_read(p: &Process, ptr: usize, len: usize) -> Result<(), isize> {
    let end = ptr.checked_add(len).ok_or(err::EFAULT)?;
    if ptr < USER_BASE || end > USER_TOP {
        return Err(err::EFAULT);
    }
    for page in (align_down(ptr, PAGE_SIZE)..end).step_by(PAGE_SIZE) {
        match memory::translate_in(p.page_table(), page) {
            Some((_, pte)) if pte & (PTE_U | PTE_R) == (PTE_U | PTE_R) => {}
            _ => return Err(err::EFAULT),
        }
    }
    Ok(())
}

fn console_write(p: &Process, ptr: usize, len: usize) -> isize {
    if len == 0 {
        return 0;
    }
    if len > CONSOLE_WRITE_MAX {
        return err::EINVAL;
    }
    if let Err(e) = validate_user_read(p, ptr, len) {
        return e;
    }
    let mut out = console::lock();
    let mut va = ptr;
    while va < ptr + len {
        let chunk = (PAGE_SIZE - va % PAGE_SIZE).min(ptr + len - va);
        let (pa, _) = memory::translate_in(p.page_table(), va).expect("validated above");
        // SAFETY: pa..pa+chunk lies in one user frame, identity-mapped in the
        // kernel, validated above; no other code mutates it while we run.
        let bytes = unsafe { core::slice::from_raw_parts(pa as *const u8, chunk) };
        out.write_bytes(bytes);
        va += chunk;
    }
    len as isize
}
