//! User programs embedded in the kernel image (built from user/ by build.rs)
//! and the boot-time run that exercises them.

use crate::{memory, println, process};

macro_rules! user_bin {
    ($name:literal) => {
        (
            $name,
            include_bytes!(concat!(env!("STRATA_USER_BIN_DIR"), "/", $name)) as &[u8],
        )
    };
}

/// Started in this order. `hog` comes first so that the others can only
/// finish before it if preemption works.
static BOOT: &[(&str, &[u8])] = &[
    user_bin!("hog"),
    user_bin!("hello"),
    user_bin!("fault-kernel-read"),
    user_bin!("fault-null-write"),
    user_bin!("fault-illegal"),
    user_bin!("syscall-check"),
];

/// Frames not in use by anything that should outlive the processes: free
/// frames plus frames permanently owned by heap size classes.
fn frame_balance() -> usize {
    memory::free_frame_count() + memory::heap_stats().class_frames
}

pub fn run_boot_programs() {
    let before = frame_balance();
    let large_before = memory::heap_stats().large_live_frames;
    for &(name, elf) in BOOT {
        let pid = process::spawn(name, elf).unwrap_or_else(|e| panic!("spawn {name}: {e:?}"));
        println!("proc: spawned pid {} ({}, {} bytes)", pid, name, elf.len());
    }
    process::run();
    let s = process::collect();
    println!(
        "proc: all processes finished: {} exited, {} killed, {} preemptions",
        s.exited, s.killed, s.preemptions
    );
    let after = frame_balance();
    assert_eq!(after, before, "frames leaked by processes");
    assert_eq!(
        memory::heap_stats().large_live_frames,
        large_before,
        "heap frames leaked"
    );
    println!(
        "proc: no frames leaked ({} free)",
        memory::free_frame_count()
    );
}
