# Architecture

This describes the intended structure. The sections marked "current" exist
today (see ROADMAP.md); everything else is a plan and will change as it meets
code.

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

## Kernel memory (current)

- RAM is identity-mapped (VA = PA) with 4 KiB pages, global, supervisor-only.
  Kernel text is R+X, rodata R, everything else R+W; no page is W+X.
- Firmware memory below the kernel and device-tree reserved regions are not
  mapped. Of the devices, only the UART, test device and PLIC are mapped.
- Physical frames: a two-bitmap allocator (`managed`, `used`) stored just after
  the kernel image. Double free and freeing reserved frames are detected.
- Heap: power-of-two size classes 16..2048 B carved from frames; larger
  requests take contiguous frames directly.
- Kernel stacks live in 64 KiB-aligned slots with an unmapped guard page at
  the bottom. The trap entry checks `sp` against the slot and, on overflow,
  switches to an emergency stack to report it.
- Lock order: scheduler (which also guards capability tables and kernel
  objects), heap, kernel page table, frames. The console lock is a leaf. All
  kernel locks mask interrupts while held.

## Processes (current)

- User space is `[0x20_0000_0000, 0x40_0000_0000)` (Sv39 root slots 128..256).
  Each process has its own root table; slots 0..128 are copied from the
  kernel's root, so kernel mappings (all without U) are shared, and slots
  128..256 are private. The kernel asserts at boot that nothing it maps
  reaches the user range.
- Each process has one thread with a 64 KiB kernel stack slot (guard page
  unmapped in the shared kernel tables).
- `sscratch` is 0 in S-mode and points at the running process's saved user
  registers in U-mode; the trap entry uses it to tell the two apart.
- The scheduler loop runs on the boot stack (xv6 style). A process thread
  returns to it on yield, timer preemption, exit or fault. The scheduler
  switches `satp` into the process before running it and back to the kernel
  table afterwards, so a finished process's tables can be freed.
- The kernel runs with interrupts masked; timer preemption and device
  interrupts happen in user mode, or while the scheduler idles in `wfi` with
  nothing runnable.
- A process blocked in IPC is not runnable. Whoever wakes it (the other side
  of an IPC, a notification signal, an object being destroyed) writes its
  results into its saved registers first.
- The kernel reads user memory by walking the process page table and using
  the identity map of the backing frame. It never dereferences user virtual
  addresses and never sets `sstatus.SUM`.

## Capabilities and IPC (current)

- One capability space for the whole system (`kcore::cap`): 16 tables of 64
  slots, one table per process, sharing a pool of 512 capability nodes. Each
  node records its parent, forming the derivation tree that `cap_revoke`
  walks. The structure is host-tested, including a 20,000-step random test
  checked against an independent model of the tree.
- Kernel objects (`kernel/src/object.rs`): endpoints, notifications and
  device memory regions are created by the kernel at boot and destroyed with
  their last capability. Reply objects are created by `call`, one per call
  waiting for an answer, and destroyed when answered or deleted. Interrupt
  lines and the debug log are fixed.
- IPC is synchronous rendezvous: the kernel copies the message directly from
  the sender's buffer to the receiver's (through the identity map) and moves
  or copies at most one capability. There is no kernel buffering.
- `call` leaves the caller blocked on a reply object; the receiver gets the
  only capability to it. Answering, deleting it or exiting all end the wait,
  the last two with `EPIPE`. The kernel tracks, per endpoint, whether any
  capability with `RECV` remains (`CapSpace::holds`); when none does, sends
  fail with `EPIPE` instead of waiting forever.
- Device registers are mapped into a driver with a software PTE bit
  (`PTE_SHARED`, RSW bit 8). Page-table teardown skips pages with that bit:
  they belong to the device memory object, not the process.
- Interrupts: the PLIC's lines are claimed by the kernel, signalled to the
  notification attached to the line, and completed only when the driver calls
  `irq_ack`. The PLIC context is fixed to hart 0, S-mode.

## Console (current)

- The UART driver is a user process, `console`, started first. The kernel
  gives it the UART's register page, its interrupt line, a notification for
  that line and the console endpoint, and stops touching the UART.
- Other programs print by sending `'W'` messages to the console endpoint
  through their `STDOUT` capability; one message is printed whole, so lines
  from different programs do not mix. Input is line-buffered with echo and
  backspace; a line goes to whoever asked for one with an `'R'` message.
- Kernel messages go through the firmware's console while the driver owns
  the UART: the SBI debug console (DBCN, an SBI 2.0 extension) where the
  firmware has it, else the legacy `console_putchar`. With neither, the
  kernel writes the UART itself, at the same safe points described next. The driver can be preempted halfway through a line, so the
  kernel holds its own output in a buffer and writes it only when the
  scheduler sees the driver blocked, i.e. between its writes. A panic writes
  immediately.
- The boot run ends when every ordinary program has ended and the driver is
  idle; the kernel then stops the driver (a daemon) and takes the console
  back.

## Kernel source layout

```
kernel/src/arch/riscv64/   entry, trap vectors, context switch
kernel/src/                memory, platform, traps, processes, syscalls
kcore/src/                 pure logic: fdt, frame allocator, heap, sv39, elf, cap, abi
user/                      user runtime and programs
```

## Boot (current)

1. QEMU loads OpenSBI at 0x80000000 and the kernel ELF at 0x80200000.
2. OpenSBI enters `_start` in S-mode with a0 = hart id, a1 = DTB address.
3. `_start` sets `gp`, `sp`, zeroes `.bss`, calls `kmain`.
4. `kmain` installs `stvec`, parses the DTB (console via SBI until then),
   switches the console to the UART, sets up frames, builds the page table and
   writes `satp`, sets up the PLIC, runs self-tests, then starts the console
   driver and the embedded user programs with their initial capabilities,
   runs them to completion, checks that no capability, kernel object or frame
   outlived them, and powers off.
