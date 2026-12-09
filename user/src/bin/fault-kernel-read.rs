//! Reads kernel memory. Kernel pages lack the U bit, so this must fault and
//! the kernel must kill only this process.
#![no_std]
#![no_main]

ulib::entry!(main);

fn main() -> i32 {
    // SAFETY: deliberately invalid; the expected outcome is a page fault.
    let v = unsafe { core::ptr::read_volatile(0x8020_0000 as *const u64) };
    ulib::println!("fault-kernel-read: read {:#x} (isolation broken)", v);
    0
}
