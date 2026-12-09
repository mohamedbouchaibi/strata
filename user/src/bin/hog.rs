//! Spins for 300 ms without ever yielding. Other programs can only make
//! progress meanwhile if the kernel preempts it.
#![no_std]
#![no_main]

use ulib::sys;

ulib::entry!(main);

fn main() -> i32 {
    let start = sys::clock_us();
    ulib::println!("hog: spinning");
    let mut spins: u64 = 0;
    while sys::clock_us() - start < 300_000 {
        spins = core::hint::black_box(spins + 1);
    }
    ulib::println!("hog: done after {} us", sys::clock_us() - start);
    0
}
