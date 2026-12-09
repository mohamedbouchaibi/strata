# Roadmap

A phase is complete only when every acceptance criterion has been exercised
against the running OS by a test that runs in CI. Status is updated from test
results, not intentions. Phases are cumulative: each release must be more
useful than the last.

Status key: **done**, **in progress**, **not started**.

## Releases

| release               | phases | criterion                                                                 |
| --------------------- | ------ | ------------------------------------------------------------------------- |
| 0.1 kernel prototype  | 1–4    | boots in QEMU; isolated user processes communicating through capabilities |
| 0.4 usable terminal   | 5–6    | create, edit and persist files; navigate directories; run several isolated programs; run scripts with pipes |
| 0.5 networked         | 7      | working network communication; at least one ported third-party program    |
| 0.6 compositional     | 8      | enforced resource contracts; independent stages run concurrently; conflicting ones are rejected; supported operations roll back |
| 0.7 graphical         | 9      | multiple windows driven by keyboard and mouse; edit and save a document; browse files; launch terminal programs |
| 0.9 workstation       | 10–11  | practical development workflow; package install; reproducible project environments |

## Phase 1: Boot, UART, panic, traps. **done** (2026-12-09)

Phase 2 resolved the hardcoded addresses and the missing stack guard below.

- [x] Kernel ELF links at 0x80200000 and is entered by OpenSBI in S-mode.
- [x] Assembly entry sets `gp` and `sp`, zeroes `.bss`, passes hart id and DTB
      address to Rust.
- [x] Polled NS16550A UART output, serialised by a lock that masks interrupts.
- [x] Panic handler prints location and message and exits QEMU with status 1.
- [x] Trap entry saves/restores all GPRs, `sstatus`, `sepc`; a breakpoint trap
      resumes at the next instruction with a live register intact.
- [x] Supervisor timer interrupts delivered (3 ticks within 1 s).
- [x] Unhandled exceptions panic with decoded cause, `sepc`, `stval`.
- [x] Smoke test: one positive and two negative QEMU boots, each under a timeout.

Verified locally on macOS arm64, QEMU 11.1.4 / OpenSBI v1.8.1. The CI workflow
has not yet run on GitHub (no remote configured).

Known limitations, carried forward:

- UART, `sifive_test` and the 10 MHz timebase are hardcoded for QEMU `virt`.
- Failure exit writes QEMU's `sifive_test` device directly: OpenSBI 1.8 on
  `virt` powers off via syscon-poweroff and drops the SRST failure reason.
- No stack guard page; a kernel stack overflow corrupts `.bss` silently.
- Single hart (`-smp 1`).
- Firmware version is whatever QEMU bundles; not pinned.

## Phase 2: Physical and virtual memory. **done** (2026-12-09)

- [x] Parse the DTB for RAM, reserved regions, UART, test device, PLIC and
      timebase; Phase 1's hardcoded UART, test device and timebase removed.
      Before the UART is known, output goes through the SBI debug console.
- [x] Physical frame allocator over all RAM, excluding firmware, kernel image,
      its own bitmaps, the DTB and reserved regions. Double free and freeing an
      unmanaged frame are detected (host tests + boot self-test).
- [x] Kernel heap (`alloc`) on top of the frame allocator.
- [x] Sv39 kernel page table with W^X; text R+X, rodata R, data/bss/stack R+W.
- [x] Guard page under the kernel stack; overflow is detected and reported.
- [x] Negative QEMU tests: write to text, execute from data, load from an
      unmapped page, stack overflow. Each produces the expected fault.
- [x] Host unit tests (30) for the DTB parser, frame allocator, heap and page
      tables, including a single-byte-corruption sweep of the DTB parser and
      randomised model-checked sequences for the allocators.

Verified locally on macOS arm64 (QEMU 11.1.4, OpenSBI v1.8.1). CI not yet run.

Known limitations, carried forward:

- 4 KiB pages only: 128 MiB of RAM costs 67 page-table frames. Superpages later.
- Identity map. User address-space placement is decided in Phase 3.
- Size-class frames are never returned by the heap; alignment above 4 KiB is
  refused.
- Device-tree `ranges` translation is not applied (buses assumed 1:1, true on
  QEMU virt). DTBs over 1 MiB are refused.
- RAM below the kernel in its region is assumed to be firmware.
- Stack overflow detection relies on the 64 KiB slot layout and on `sscratch`;
  Phase 3's user trap path must preserve both. A single frame larger than
  4 KiB can step over the guard page. The emergency stack has no guard.
- Frame allocation is a linear bitmap scan.
- Page-table pages are never freed (`unmap` leaves intermediate tables).
- PLIC is discovered but not mapped or used.
- Single hart; firmware version still not pinned.

## Phase 3: Processes, scheduling, ELF loading, syscall ABI. **done** (2026-12-10)

- [x] Address-space split decided: kernel stays identity-mapped below
      `0x20_0000_0000`; user space is `[0x20_0000_0000, 0x40_0000_0000)`, Sv39
      root slots 128..256. Asserted at boot.
- [x] Per-process Sv39 root sharing the kernel's slots 0..128; user pages U,
      kernel pages not. A user load from kernel text faults.
- [x] Trap path distinguishes U/S traps via `sscratch` and runs user traps on a
      per-process 64 KiB kernel stack slot with an unmapped guard page.
- [x] ELF64 loader for static executables embedded in the image (built from
      `user/` by `kernel/build.rs`). Validation in `kcore::elf`, host-tested
      including a corruption sweep.
- [x] Documented syscall ABI (`docs/abi.md`); user buffers validated against
      the process page table and read through the kernel identity map. Bad
      pointers, wrapping lengths and unknown numbers return errors (tested by
      `syscall-check`).
- [x] Preemptive round-robin on the 10 ms timer tick. Tested: `hog` spins
      300 ms without yielding, and the other programs finish before it.
- [x] Faulting processes (kernel read, null write, privileged CSR) are killed
      with the cause reported; the rest run to completion.
- [x] All frames are returned after every process exits (checked at boot).

Verified locally on macOS arm64. CI not yet run.

Known limitations, carried forward:

- No ASIDs: every switch writes `satp` and flushes the whole TLB.
- One thread per process; no blocking, sleeping or process creation from
  userspace; programs are fixed at build time.
- Kernel and user code are soft-float; FP state is never saved. Adding FP
  requires saving `f` registers and `fcsr` on switch.
- The kernel is not preemptible and runs with interrupts masked; a long
  syscall delays every other process.
- Kernel-stack overflow detection inside a process thread uses the same slot
  check as the boot stack but has no dedicated test.
- `console_write` holds the console lock for up to 64 KiB of polled output.
- The kernel image embeds user binaries, so it grows with them.

## Phase 4: Capabilities, IPC, userspace services. **not started**

- [ ] Per-process capability table; handles are (index, generation), validated
      on every use; stale, out-of-range and wrong-type handles rejected.
- [ ] Rights can be reduced on derivation, never amplified; exclusive
      transfer invalidates the source handle; revocation of derived caps.
- [ ] Synchronous IPC endpoints with capability transfer; async notifications
      for interrupts.
- [ ] UART driver moved to a userspace service; PLIC interrupts delivered to it.
- [ ] Enforcement is by kernel checks, not Rust types.

## Phase 5: Storage. **not started**

- [ ] VirtIO block driver (userspace service).
- [ ] VFS layer: paths, directories, open/read/write/close, permissions.
- [ ] A documented persistent filesystem with checksums and crash recovery;
      files survive a reboot of QEMU with the same disk image.
- [ ] Crash tests: power-off injected at each write step; fsck finds no
      corruption, or detects and reports it.

## Phase 6: Shell and utilities. **not started**

- [ ] Interactive shell on the serial console with line editing.
- [ ] Program execution from the filesystem, pipes, redirection, scripts.
- [ ] Core utilities: ls, cat, cp, mv, rm, mkdir, echo, ps, kill, a text editor.
- [ ] Release 0.4 criterion demonstrated by a scripted QEMU test.

## Phase 7: Networking, libc, first ports. **not started**

- [ ] VirtIO net driver; TCP/IP via a ported stack (candidate: smoltcp).
- [ ] Sockets, DNS resolver, HTTP client.
- [ ] libc integration (candidates: relibc, a newlib/musl port) for a POSIX subset.
- [ ] At least one third-party C program cross-compiled and running.

## Phase 8: Resource semantics, composition, transactional workspaces. **not started**

- [ ] Host-testable `semantics` crate implementing fragment M0 of
      `docs/spec/resource-model.md`; bounded exhaustive tests of its propositions.
- [ ] Interference checker over capability-enforced footprints, not declared ones.
- [ ] Shell runs independent pipeline stages concurrently; conflicting
      stages are rejected with the conflicting resource named.
- [ ] Workspaces with checkpoint/rollback for filesystem-managed state;
      irreversible operations (network send, device I/O) refused or flagged.
- [ ] Fault injection at every step of supported transactions.
- [ ] `strata run --read/--write/--deny-network` permission grants.

## Phase 9: Graphics and input. **not started**

- [ ] VirtIO GPU framebuffer, VirtIO keyboard and mouse.
- [ ] Window server, font rendering (ported), GUI toolkit.

## Phase 10: Applications, packages, SDK. **not started**

Console, Archive, Scribe, Atlas, Observatory, Packages, Settings; package
format with integrity and resource requirements; documented SDK.

## Phase 11: Diagram integration. **not started**

Prerequisite: inspect Diagram's actual repository and semantics. No interface
is assumed before that.

## Phase 12: Reliability, performance, security audit, portability. **not started**
