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

## Phase 2: Physical and virtual memory. **not started**

- [ ] Parse the DTB for RAM ranges, UART base, timebase, PLIC; remove Phase 1
      hardcoded values.
- [ ] Physical frame allocator over usable RAM, excluding firmware, kernel and
      DTB. A frame is never handed out twice without a free; double free panics.
- [ ] Kernel heap (`alloc`) on top of the frame allocator.
- [ ] Sv39 kernel page tables with W^X (text R+X, rodata R, data/bss R+W).
- [ ] Guard page under each kernel stack; overflow faults. Tested.
- [ ] Negative tests: write to text, execute from data, touch unmapped memory.
- [ ] Host-side unit tests for allocator bookkeeping.

## Phase 3: Processes, scheduling, ELF loading, syscall ABI. **not started**

- [ ] Per-process Sv39 address space; user pages U, kernel pages not.
- [ ] Trap path switches to a per-thread kernel stack via `sscratch`.
- [ ] ELF64 loader for statically linked user programs embedded in the image.
- [ ] Documented syscall ABI; user pointers validated, never trusted.
- [ ] Preemptive round-robin scheduler on the timer tick.
- [ ] A faulting process is terminated; kernel and other processes continue.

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
