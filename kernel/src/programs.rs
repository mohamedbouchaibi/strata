//! User programs embedded in the kernel image (built from user/ by build.rs)
//! and the boot-time run that exercises them.
//!
//! The first process is `console`, a user-space UART driver. The kernel hands
//! it the UART's registers, its interrupt line and a notification for that
//! line, and from then on writes its own messages through the SBI debug
//! console instead of the UART. Every other program gets, as initial handle
//! 0, a send-only capability to the console's endpoint badged with its pid.

use crate::object::{Device, IrqLine};
use crate::{console, memory, plic, println, process};
use kcore::abi::initial_handle;
use kcore::cap::{Cap, Kind, Object, Rights};
use kcore::fdt::Platform;

macro_rules! user_bin {
    ($name:literal) => {
        (
            $name,
            include_bytes!(concat!(env!("STRATA_USER_BIN_DIR"), "/", $name)) as &[u8],
        )
    };
}

/// Extra initial capabilities, after STDOUT, in slot order.
#[derive(Clone, Copy)]
enum Extra {
    None,
    /// Debug log (WRITE).
    Log,
    /// A fresh endpoint (SEND|RECV|GRANT) and notification (SEND|RECV).
    CapCheck,
    /// SEND|RECV on cap-check's endpoint, badged 77.
    CapPeer,
    /// A fresh endpoint (SEND|RECV|GRANT) to receive replies on.
    Reply,
}

/// Started in this order after the console. `hog` comes first so that the
/// others can only finish before it if preemption works. `cap-peer` must
/// follow `cap-check`.
static BOOT: &[(&str, &[u8], Extra)] = &[
    (user_bin!("hog").0, user_bin!("hog").1, Extra::None),
    (user_bin!("hello").0, user_bin!("hello").1, Extra::None),
    (
        user_bin!("fault-kernel-read").0,
        user_bin!("fault-kernel-read").1,
        Extra::None,
    ),
    (
        user_bin!("fault-null-write").0,
        user_bin!("fault-null-write").1,
        Extra::None,
    ),
    (
        user_bin!("fault-illegal").0,
        user_bin!("fault-illegal").1,
        Extra::None,
    ),
    (
        user_bin!("syscall-check").0,
        user_bin!("syscall-check").1,
        Extra::Log,
    ),
    (
        user_bin!("cap-check").0,
        user_bin!("cap-check").1,
        Extra::CapCheck,
    ),
    (
        user_bin!("cap-peer").0,
        user_bin!("cap-peer").1,
        Extra::CapPeer,
    ),
    (
        user_bin!("readline-check").0,
        user_bin!("readline-check").1,
        Extra::Reply,
    ),
];

static CONSOLE: (&str, &[u8]) = user_bin!("console");

const SR: Rights = Rights::SEND.union(Rights::RECV);
const SRG: Rights = SR.union(Rights::GRANT);
const RW: Rights = Rights::READ.union(Rights::WRITE);
const LOG: Object = Object {
    kind: Kind::DebugLog,
    id: 0,
};

/// Frames not in use by anything that should outlive the processes: free
/// frames plus frames permanently owned by heap size classes.
fn frame_balance() -> usize {
    memory::free_frame_count() + memory::heap_stats().class_frames
}

fn cap(object: Object, rights: Rights) -> Cap {
    Cap {
        object,
        rights,
        badge: 0,
    }
}

fn give(k: &mut process::Kernel, pid: usize, slot: usize, c: Cap) {
    let h = k.grant(pid, c).expect("initial capability");
    assert_eq!(h, initial_handle(slot));
}

fn start_console(p: &Platform) -> usize {
    let uart = p.uart.expect("device tree has no UART");
    let irq = p.uart_irq.expect("UART has no interrupt");
    assert!(p.plic.is_some(), "device tree has no PLIC");
    let (name, elf) = CONSOLE;
    let pid =
        process::spawn(name, elf, true, 0).unwrap_or_else(|e| panic!("spawn {name}: {e:?}"));
    process::with_kernel(|k| {
        let ep = k.objects.new_endpoint();
        let n = k.objects.new_notification();
        let dev = k.objects.new_device(Device::Mmio(uart));
        k.objects.irqs.push(IrqLine {
            irq,
            notification: n,
            bit: 1,
            claimed: false,
        });
        let id = |kind, id| Object { kind, id };
        give(k, pid, 0, cap(id(Kind::Endpoint, ep), SRG));
        give(
            k,
            pid,
            1,
            cap(id(Kind::DeviceMemory, dev), RW),
        );
        give(
            k,
            pid,
            2,
            cap(
                id(Kind::Irq, (k.objects.irqs.len() - 1) as u32),
                Rights::WRITE,
            ),
        );
        give(k, pid, 3, cap(id(Kind::Notification, n), SR));
        give(k, pid, 4, cap(LOG, Rights::WRITE));
    });
    plic::set_priority(irq, 1);
    plic::enable(irq);
    println!(
        "proc: spawned pid {pid} ({name}, {} bytes), uart {:#x} irq {irq} handed over",
        elf.len(),
        uart.base
    );
    console::defer_to_user_driver();
    pid
}

pub fn run_boot_programs(p: &Platform, _disk: Option<kcore::fdt::VirtioMmio>) {
    let before = frame_balance();
    let large_before = memory::heap_stats().large_live_frames;
    let console_pid = start_console(p);
    let mut cap_check = 0;
    for &(name, elf, extra) in BOOT {
        let pid =
            process::spawn(name, elf, false, 0).unwrap_or_else(|e| panic!("spawn {name}: {e:?}"));
        process::with_kernel(|k| {
            let h = k
                .grant_derived(
                    console_pid,
                    initial_handle(0),
                    pid,
                    Rights::SEND,
                    Some(pid as u64),
                )
                .expect("stdout capability");
            assert_eq!(h, initial_handle(0));
            match extra {
                Extra::None => {}
                Extra::Log => give(k, pid, 1, cap(LOG, Rights::WRITE)),
                Extra::CapCheck => {
                    let ep = k.objects.new_endpoint();
                    let n = k.objects.new_notification();
                    give(
                        k,
                        pid,
                        1,
                        cap(
                            Object {
                                kind: Kind::Endpoint,
                                id: ep,
                            },
                            SRG,
                        ),
                    );
                    give(
                        k,
                        pid,
                        2,
                        cap(
                            Object {
                                kind: Kind::Notification,
                                id: n,
                            },
                            SR,
                        ),
                    );
                    cap_check = pid;
                }
                Extra::CapPeer => {
                    assert!(cap_check != 0, "cap-peer needs cap-check");
                    let h = k
                        .grant_derived(cap_check, initial_handle(1), pid, SR, Some(77))
                        .expect("peer endpoint");
                    assert_eq!(h, initial_handle(1));
                }
                Extra::Reply => {
                    let ep = k.objects.new_endpoint();
                    give(
                        k,
                        pid,
                        1,
                        cap(
                            Object {
                                kind: Kind::Endpoint,
                                id: ep,
                            },
                            SRG,
                        ),
                    );
                }
            }
        });
        println!("proc: spawned pid {} ({}, {} bytes)", pid, name, elf.len());
    }
    process::run();
    console::end_deferral();
    let s = process::collect();
    println!(
        "proc: all processes finished: {} exited, {} killed, {} daemon{} stopped, {} preemptions",
        s.exited,
        s.killed,
        s.stopped,
        if s.stopped == 1 { "" } else { "s" },
        s.preemptions
    );
    println!("cap: no capabilities or objects outlived their processes");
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
