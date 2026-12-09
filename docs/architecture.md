# Architecture

This describes the intended structure. Only the kernel's boot path exists today
(see ROADMAP.md); everything else is a plan and will change as it meets code.

## Layers

```
applications      Console, Scribe, Archive, Atlas, Observatory, ported software
interfaces        conventional: POSIX subset + libc     native: capabilities,
                                                        effects, transactions,
                                                        typed channels
services (user)   filesystem, block/net/display/input drivers, network stack,
                  package manager, workspace/transaction service, composer
microkernel       memory, address spaces, threads, scheduling, traps, IPC,
                  capability tables
platform          OpenSBI, QEMU virt: UART, CLINT/PLIC, VirtIO block/net/gpu/input
```

## Principles

- **Small kernel.** The kernel provides address spaces, threads, scheduling,
  IPC and capabilities. Drivers, filesystems, the network stack and the
  composition/transaction machinery run as userspace services unless there is
  a measured reason otherwise.
- **One security model.** Both application interfaces are libraries over the
  same syscalls. A POSIX program gets a capability set at launch, derived from
  what the user grants (`--read`, `--write`, `--deny-network`); `open()` is
  resolved by the filesystem service against that set. There is no ambient
  authority to bypass.
- **Authority is checked by the kernel**, on integer handles supplied by
  untrusted code. Rust types protect the kernel from itself, not from userspace.
- **The resource model is opt-in for programs but not for the kernel.**
  Conventional programs need not declare effects. Guarantees such as "these two
  stages may run in parallel" or "this workspace can be rolled back" are only
  offered for computations whose access is confined by capabilities or
  mediated by a transactional service, never on declared metadata alone.
- **Reuse above the kernel.** Toolchains, TCP/IP, cryptography, fonts,
  compression and a browser engine are ported, not rewritten.

## Kernel source layout (target)

```
kernel/src/arch/riscv64/   entry, trap vectors, context switch, Sv39 specifics
kernel/src/                architecture-independent: memory, sched, ipc, cap
```

Hardware addresses are currently hardcoded for QEMU virt; Phase 2 moves them to
device-tree discovery.

## Boot (current)

1. QEMU loads OpenSBI at 0x80000000 and the kernel ELF at 0x80200000.
2. OpenSBI enters `_start` in S-mode with a0 = hart id, a1 = DTB address.
3. `_start` sets `gp`, `sp` (64 KiB stack), zeroes `.bss`, calls `kmain`.
4. `kmain` prints the banner, installs `stvec`, runs trap and timer self-tests,
   and powers off through SBI SRST (or QEMU's `sifive_test` device on failure).
