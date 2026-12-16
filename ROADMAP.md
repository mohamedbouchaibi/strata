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

Release 0.1's criterion is met as of Phase 4 (local runs and CI).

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

Verified locally on macOS arm64, QEMU 11.1.4 / OpenSBI v1.8.1. CI has passed on
GitHub (ubuntu-24.04 and macos-15) since 2026-12-13; the first runs failed on
test-harness problems described under Phase 4.

Known limitations, carried forward:

- UART, `sifive_test` and the 10 MHz timebase are hardcoded for QEMU `virt`.
- Failure exit writes QEMU's `sifive_test` device directly: OpenSBI 1.8 on
  `virt` powers off via syscon-poweroff and drops the SRST failure reason.
  QEMU handles that write asynchronously; until Phase 4 the kernel fell
  through to SRST at once, and OpenSBI's poweroff could replace the exit code
  with 0 (seen once in about 20 negative runs). The kernel now waits up to a
  second for the machine to stop before falling back to SRST.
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

Verified locally on macOS arm64 (QEMU 11.1.4, OpenSBI v1.8.1). CI passes since
2026-12-13.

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

Verified locally on macOS arm64. CI passes since 2026-12-13.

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

## Phase 4: Capabilities, IPC, userspace services. **done** (2026-12-13)

- [x] Per-process capability table; handles are (index, generation),
      validated on every use. Malformed (`EBADH`), stale (`ESTALE`) and
      wrong-kind (`EKIND`) handles get distinct errors (`cap-check`,
      host tests).
- [x] Rights can be reduced on derivation, never amplified; copying needs
      `GRANT`; moving invalidates the source handle; revocation deletes all
      descendants across processes. Host tests include a 20,000-step random
      test against an independent model of the derivation tree; `cap-check`
      and `cap-peer` exercise copy, move and revoke between two processes.
- [x] Synchronous IPC endpoints with capability transfer (copy or move);
      notifications, which a process can bind so that `recv` also returns
      them.
- [x] UART driver moved to a user process (`console`): it maps the UART's
      registers, gets PLIC interrupts through a notification, and serves
      output and line input over its endpoint. The smoke test types a line
      into the serial port and checks it comes back (`readline-check`).
- [x] Enforcement is by kernel checks on integer handles from untrusted
      code; every capability, endpoint and notification is accounted for
      after the run (checked at boot).

Verified locally on macOS arm64 (QEMU 11.1.4, OpenSBI v1.8.1): 47 host tests,
7 smoke cases, the full smoke suite repeated without a failure. CI passed on
ubuntu-24.04 (QEMU's OpenSBI 1.3) and macos-15 on 2026-12-13.

Fixed along the way: the kernel stopped the console driver while it still held
a line from a program that had just exited (the smoke test caught the missing
line), and the failure exit race described under Phase 1. The first CI runs
failed on Ubuntu only because a NUL byte in the firmware banner made `grep`
treat the log as binary (the smoke test now uses `grep -a`), and on macOS
because of the exit race. They also showed that Ubuntu's QEMU ships OpenSBI
1.3, which reports SBI 1.0; its kernel output after the handover arrived, so
it does provide the debug console. Firmware without it would lose all kernel
output after the handover, so the kernel now falls back to the legacy
`console_putchar`, or to the UART itself; all three paths were booted locally
by forcing each one.

Known limitations, carried forward:

- An endpoint lives as long as any capability to it, including send-only
  ones held by clients. Since 2026-12-16 a sender or caller is told when
  nobody can receive any more, or when a call is not answered (`EPIPE`,
  exercised by `cap-check`; the wake-up of senders already queued at that
  moment has no deterministic test). There is still no general way to wait
  for another process's exit.
- No timeouts or non-blocking IPC; one capability per message; messages are
  cut to the receiver's buffer without telling the sender. `call` with
  one-shot reply capabilities was added on 2026-12-16.
- Authority is checked at call time; a blocked sender whose capability is
  revoked still delivers.
- Fixed sizes: 16 capability tables of 64 slots, 512 capabilities in all;
  revocation is quadratic in the capability pool.
- All capabilities are granted by the kernel at boot; there is no process
  creation or object creation from userspace yet.
- The PLIC context is hardcoded for hart 0 in S-mode.
- Kernel output is held back (up to 8 KiB, then dropped and counted) while
  the console driver owns the UART, so kernel lines can appear later than the
  events they describe.
- Input already waiting in the UART when the firmware starts can be lost:
  OpenSBI reads the receive register while setting the UART up (seen with
  input piped in at boot).
- The console driver is stopped by the kernel at the end of the boot run;
  there is no shutdown protocol for services.
- `console_write` (now gated by a debug-log capability) remains as a kernel
  escape hatch for diagnostics.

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
