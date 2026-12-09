//! Writes near address zero, which no process maps.
#![no_std]
#![no_main]

ulib::entry!(main);

fn main() -> i32 {
    // SAFETY: deliberately invalid; the expected outcome is a page fault.
    unsafe { core::ptr::write_volatile(0x10 as *mut u64, 1) };
    ulib::println!("fault-null-write: survived (isolation broken)");
    0
}
