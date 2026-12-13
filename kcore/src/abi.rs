//! The user/kernel ABI, shared by the kernel and `user/ulib`.
//! Documented in docs/abi.md; changing a value here is an ABI break.

/// User virtual addresses are confined to `[USER_BASE, USER_TOP)`, which is
/// Sv39 root slots 128..256. The kernel maps nothing there.
pub const USER_BASE: usize = 0x20_0000_0000;
pub const USER_TOP: usize = 0x40_0000_0000;
pub const USER_ROOT_SLOTS: core::ops::Range<usize> = 128..256;

/// The initial user stack occupies `[USER_STACK_TOP - USER_STACK_SIZE,
/// USER_STACK_TOP)`. The page above and the page below are left unmapped.
pub const USER_STACK_TOP: usize = USER_TOP - 0x1000;
pub const USER_STACK_SIZE: usize = 16 * 1024;

/// Handle of the i-th initial capability (slots are filled in order, first
/// generation). By convention slot 0 is the console endpoint (SEND) for
/// ordinary programs.
pub const fn initial_handle(i: usize) -> usize {
    1 << 16 | i
}
pub const STDOUT: usize = initial_handle(0);

/// Syscall numbers, passed in a7. Arguments in a0..a5, results in a0..a3.
pub mod sys {
    /// exit(code: i32) -> !
    pub const EXIT: usize = 0;
    /// console_write(debuglog, ptr, len) -> len. Needs a DebugLog capability
    /// with WRITE. Writes straight to the kernel's debug console.
    pub const CONSOLE_WRITE: usize = 1;
    pub const YIELD: usize = 2;
    pub const GETPID: usize = 3;
    pub const CLOCK_US: usize = 4;

    /// cap_info(h) -> kind; a1 = rights, a2 = badge
    pub const CAP_INFO: usize = 10;
    /// cap_derive(h, rights, badge) -> new handle in the caller's table.
    /// badge 0 keeps the source badge.
    pub const CAP_DERIVE: usize = 11;
    pub const CAP_DELETE: usize = 12;
    /// cap_revoke(h) -> number of descendants deleted
    pub const CAP_REVOKE: usize = 13;

    /// send(ep, buf, len, cap, flags) -> 0. Blocks until a receiver takes the
    /// message. `cap` (0 for none) is copied (needs GRANT) or, with
    /// SEND_MOVE, moved to the receiver.
    pub const SEND: usize = 20;
    /// recv(ep, buf, maxlen) -> len; a1 = badge or notification bits,
    /// a2 = received capability handle or 0, a3 = RECV_MESSAGE or
    /// RECV_NOTIFICATION. Blocks.
    pub const RECV: usize = 21;
    /// notify_signal(n, bits) -> 0
    pub const NOTIFY_SIGNAL: usize = 22;
    /// notify_wait(n) -> bits (non-zero). Blocks.
    pub const NOTIFY_WAIT: usize = 23;
    /// notify_bind(n) -> 0. While bound, the caller's `recv` on any endpoint
    /// also returns when the notification is signalled.
    pub const NOTIFY_BIND: usize = 24;

    /// irq_ack(irq) -> 0. Re-enables the interrupt line after handling.
    pub const IRQ_ACK: usize = 30;
    /// map_device(dev, vaddr) -> 0. Maps the device region at vaddr.
    pub const MAP_DEVICE: usize = 31;
}

pub const SEND_MOVE: usize = 1;
pub const RECV_MESSAGE: usize = 0;
pub const RECV_NOTIFICATION: usize = 1;
/// Largest IPC payload in bytes.
pub const IPC_MAX: usize = 256;

/// Capability kinds as returned by cap_info.
pub mod kind {
    pub const ENDPOINT: usize = 1;
    pub const NOTIFICATION: usize = 2;
    pub const DEVICE_MEMORY: usize = 3;
    pub const IRQ: usize = 4;
    pub const DEBUG_LOG: usize = 5;
}

/// Rights bits (same as kcore::cap::Rights).
pub mod rights {
    pub const READ: usize = 1 << 0;
    pub const WRITE: usize = 1 << 1;
    pub const SEND: usize = 1 << 2;
    pub const RECV: usize = 1 << 3;
    pub const GRANT: usize = 1 << 4;
}

/// Error results are small negative numbers.
pub mod err {
    pub const ENOSYS: isize = -1;
    pub const EFAULT: isize = -2;
    pub const EINVAL: isize = -3;
    /// Handle 0 or slot index out of range.
    pub const EBADH: isize = -4;
    /// Handle names a deleted, moved or revoked capability.
    pub const ESTALE: isize = -5;
    /// Capability is for a different kind of object.
    pub const EKIND: isize = -6;
    /// Missing right, attempted amplification, or copy without GRANT.
    pub const EPERM: isize = -7;
    /// Capability table or kernel object table full.
    pub const ENOSPC: isize = -8;
    /// Resource already in use (e.g. notification already bound).
    pub const EBUSY: isize = -9;
}

/// Largest buffer `console_write` accepts.
pub const CONSOLE_WRITE_MAX: usize = 64 * 1024;
