//! Device-tree discovery. Configures the console, shutdown device and timer
//! from the tree OpenSBI passes in a1.

use crate::{console, sbi, timer};
use kcore::fdt::{self, Platform};

/// Upper bound on a device tree we are willing to read. QEMU's is ~5 KiB.
const MAX_DTB_SIZE: usize = 1 << 20;

pub fn probe(dtb: usize) -> Platform {
    assert!(
        dtb != 0 && dtb.is_multiple_of(8),
        "invalid device tree pointer {dtb:#x}"
    );
    // SAFETY: OpenSBI passes the physical address of a DTB in RAM; paging is
    // off, so it is directly addressable. The header is read first to bound
    // the length of the second borrow.
    let header = unsafe { core::slice::from_raw_parts(dtb as *const u8, 8) };
    let size = fdt::total_size(header).unwrap_or_else(|e| panic!("device tree: {e:?}"));
    assert!(size <= MAX_DTB_SIZE, "device tree claims {size} bytes");
    // SAFETY: as above, with the length the header declares.
    let blob = unsafe { core::slice::from_raw_parts(dtb as *const u8, size) };
    let p = fdt::parse(blob).unwrap_or_else(|e| panic!("device tree: {e:?}"));

    if let Some(uart) = p.uart {
        console::set_uart(uart.base as usize);
    }
    if let Some(test) = p.test_device {
        sbi::set_test_device(test.base as usize);
    }
    timer::set_timebase(
        p.timebase_hz
            .expect("device tree has no timebase-frequency"),
    );
    p
}
