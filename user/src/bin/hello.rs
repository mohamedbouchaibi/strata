//! Prints its pid and exits 0.
#![no_std]
#![no_main]

ulib::entry!(main);

fn main() -> i32 {
    ulib::println!("hello from pid {}", ulib::sys::getpid());
    0
}
