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

/// Syscall numbers, passed in a7. Arguments in a0..a5, result in a0.
pub mod sys {
    /// exit(code: i32) -> !
    pub const EXIT: usize = 0;
    /// console_write(ptr, len) -> bytes written
    pub const CONSOLE_WRITE: usize = 1;
    /// yield() -> 0
    pub const YIELD: usize = 2;
    /// getpid() -> pid
    pub const GETPID: usize = 3;
    /// clock_us() -> microseconds since boot
    pub const CLOCK_US: usize = 4;
}

/// Error results are small negative numbers.
pub mod err {
    pub const ENOSYS: isize = -1;
    pub const EFAULT: isize = -2;
    pub const EINVAL: isize = -3;
}

/// Largest buffer `console_write` accepts.
pub const CONSOLE_WRITE_MAX: usize = 64 * 1024;
