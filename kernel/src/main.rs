#![no_std]
#![no_main]

mod console;
mod sbi;
mod selftest;
mod timer;
mod trap;

use core::panic::PanicInfo;
use core::sync::atomic::{AtomicBool, Ordering};

core::arch::global_asm!(include_str!("arch/riscv64/entry.s"));
core::arch::global_asm!(include_str!("arch/riscv64/trap.s"));

extern "C" {
    static __kernel_start: u8;
    static __kernel_end: u8;
    static __stack_bottom: u8;
    static __stack_top: u8;
}

fn addr(sym: &u8) -> usize {
    sym as *const u8 as usize
}

#[no_mangle]
extern "C" fn kmain(hart_id: usize, dtb: usize) -> ! {
    println!();
    println!("Strata {} (riscv64, S-mode)", env!("CARGO_PKG_VERSION"));
    println!("boot: hart {} dtb {:#x}", hart_id, dtb);

    // SAFETY: linker-defined symbols; only their addresses are used.
    let (ks, ke, sb, st) = unsafe {
        (
            addr(&__kernel_start),
            addr(&__kernel_end),
            addr(&__stack_bottom),
            addr(&__stack_top),
        )
    };
    println!(
        "boot: image {:#x}..{:#x} ({} KiB)",
        ks,
        ke,
        (ke - ks) / 1024
    );
    println!("boot: stack {:#x}..{:#x}", sb, st);

    let (major, minor) = sbi::spec_version();
    let id = sbi::impl_id();
    println!(
        "sbi: spec v{}.{}, impl {} ({}) version {:#x}",
        major,
        minor,
        sbi::impl_name(id),
        id,
        sbi::impl_version()
    );
    assert!(sbi::has_time(), "SBI TIME extension is required");
    assert!(sbi::has_srst(), "SBI SRST extension is required");

    trap::init();
    selftest::run();
    selftest::run_negative();

    println!("STRATA BOOT OK");
    sbi::shutdown(false)
}

static PANICKING: AtomicBool = AtomicBool::new(false);

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    trap::disable_interrupts();
    if !PANICKING.swap(true, Ordering::Relaxed) {
        console::print_emergency(format_args!("\nKERNEL PANIC: {}\n", info));
    }
    sbi::shutdown(true)
}
