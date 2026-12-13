//! virtio-mmio discovery. Drivers run in user space; the kernel only finds
//! devices to hand to them, and resets a device before freeing memory it
//! could still write to.
//!
//! Only the modern interface (version 2) is supported. QEMU presents the
//! legacy one (version 1) unless started with
//! `-global virtio-mmio.force-legacy=false`.

use crate::println;
use core::ptr::{read_volatile, write_volatile};
use kcore::fdt::{Platform, VirtioMmio};

const MAGIC: u32 = 0x7472_6976; // "virt"
const REG_MAGIC: usize = 0x000;
const REG_VERSION: usize = 0x004;
const REG_DEVICE_ID: usize = 0x008;
const REG_STATUS: usize = 0x070;
const DEVICE_BLOCK: u32 = 2;

fn read32(base: usize, off: usize) -> u32 {
    // SAFETY: virtio-mmio windows from the device tree are identity-mapped
    // (memory::init_paging); 32-bit aligned register reads.
    unsafe { read_volatile((base + off) as *const u32) }
}

/// Finds the first modern virtio block device. Reports every virtio device
/// present, including ones it cannot use.
pub fn find_block(p: &Platform) -> Option<VirtioMmio> {
    let mut found = None;
    let mut slots: [Option<VirtioMmio>; kcore::fdt::MAX_VIRTIO] = [None; kcore::fdt::MAX_VIRTIO];
    for (s, v) in slots.iter_mut().zip(p.virtio()) {
        *s = Some(*v);
    }
    // Tree order is not address order on QEMU; report by address.
    slots.sort_by_key(|s| s.map_or(u64::MAX, |v| v.region.base));
    for v in slots.iter().flatten() {
        let base = v.region.base as usize;
        if read32(base, REG_MAGIC) != MAGIC {
            continue;
        }
        let id = read32(base, REG_DEVICE_ID);
        if id == 0 {
            continue; // empty slot
        }
        let version = read32(base, REG_VERSION);
        if id != DEVICE_BLOCK {
            println!(
                "virtio: device type {id} at {base:#x} irq {} (no driver)",
                v.irq
            );
        } else if version != 2 {
            println!(
                "virtio: block device at {base:#x} uses the legacy interface (version {version}); \
                 start QEMU with -global virtio-mmio.force-legacy=false"
            );
        } else if found.is_none() {
            println!("virtio: block device at {base:#x} irq {}", v.irq);
            found = Some(*v);
        } else {
            println!("virtio: second block device at {base:#x} not used");
        }
    }
    if found.is_none() {
        println!("virtio: no block device");
    }
    found
}

/// Resets the device: once the status register reads 0 it no longer
/// accesses driver memory (virtio 1.2, 2.1.2 and 4.2.2.1).
pub fn reset(base: usize) {
    // SAFETY: as in read32; writing 0 to the status register resets.
    unsafe { write_volatile((base + REG_STATUS) as *mut u32, 0) };
    for _ in 0..1_000_000 {
        if read32(base, REG_STATUS) == 0 {
            return;
        }
    }
    panic!("virtio device at {base:#x} did not reset");
}
