#![no_std]
#![no_main]

extern crate alloc;

mod console;
mod memory;
mod object;
mod platform;
mod plic;
mod process;
mod programs;
mod sbi;
mod selftest;
mod sync;
mod syscall;
mod timer;
mod trap;
mod virtio;

use core::panic::PanicInfo;
use core::sync::atomic::{AtomicBool, Ordering};

core::arch::global_asm!(include_str!("arch/riscv64/entry.s"));
core::arch::global_asm!(include_str!("arch/riscv64/trap.s"));

#[no_mangle]
extern "C" fn kmain(hart_id: usize, dtb: usize) -> ! {
    trap::init();
    // Until the device tree names a UART, output goes through the SBI console.
    let platform = platform::probe(dtb);

    println!();
    println!("Strata {} (riscv64, S-mode)", env!("CARGO_PKG_VERSION"));
    println!(
        "boot: hart {} dtb {:#x} ({} bytes)",
        hart_id, dtb, platform.total_size
    );
    for r in platform.memory.as_slice() {
        println!("dtb: memory {:#x}..{:#x}", r.base, r.end());
    }
    for r in platform.reserved.as_slice() {
        println!("dtb: reserved {:#x}..{:#x}", r.base, r.end());
    }
    if let Some(u) = platform.uart {
        println!("dtb: uart ns16550a at {:#x}", u.base);
    }
    println!("dtb: timebase {} Hz", timer::timebase_hz());
    if !platform.bootargs().is_empty() {
        println!(
            "boot: args \"{}\"",
            core::str::from_utf8(platform.bootargs()).unwrap_or("(not UTF-8)")
        );
    }

    let k = memory::kernel_layout();
    println!(
        "boot: image {:#x}..{:#x} ({} KiB)",
        k.start,
        k.end,
        (k.end - k.start) / 1024
    );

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
    println!("sbi: firmware console: {}", sbi::console_name());
    assert!(sbi::has_time(), "SBI TIME extension is required");
    assert!(sbi::has_srst(), "SBI SRST extension is required");

    memory::init_frames(&platform, dtb);
    memory::init_paging(&platform);
    if let Some(plic) = platform.plic {
        plic::init(plic.base as usize);
        println!("plic: {:#x}", plic.base);
    }

    let disk = virtio::find_block(&platform);

    selftest::run();
    selftest::run_negative();
    programs::run_boot_programs(&platform, disk);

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
