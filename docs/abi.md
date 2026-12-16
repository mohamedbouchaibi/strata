# User/kernel ABI (version 2, unstable)

Source of truth: `kcore/src/abi.rs`, shared by the kernel and `user/ulib`.
Until the first release this ABI may change without notice. Version 1 added
capabilities, IPC, notifications and device access (Phase 4) and changed
`console_write`. Version 2 adds `call` with reply capabilities and `EPIPE`,
returns the physical address from `map_device` (it returned 0), and doubles
the initial stack.

## Executables

- Statically linked ELF64, `ET_EXEC`, `EM_RISCV`, little-endian.
- Built for `riscv64imac` (no floating point). FP instructions trap as illegal
  and kill the process; `sstatus.FS` is Off in user mode.
- Up to 8 `PT_LOAD` segments, all inside `[USER_BASE, USER_TOP)` =
  `[0x20_0000_0000, 0x40_0000_0000)`. No segment may be both writable and
  executable; writable implies readable; no two segments may share a page.
  `PT_INTERP` and `PT_DYNAMIC` are rejected. The entry point must lie in an
  executable segment.
- `.bss` is the zero-filled tail of a segment (`p_memsz > p_filesz`).

## Initial state

- `pc` = ELF entry, `sp` = `USER_STACK_TOP` = `0x3f_ffff_f000`.
- 32 KiB of zeroed stack below `sp`; the page below the stack and the page
  above it are unmapped.
- `a0` holds a word chosen by whoever started the process (0 for every boot
  program so far). All other registers are zero. There is no environment.
- A capability table holding the capabilities the kernel granted at spawn, in
  slots 0, 1, 2, ... with handles `initial_handle(i)` = `1 << 16 | i`. Slot 0
  (`STDOUT`) is a send-only capability to the console service's endpoint,
  badged with the process id. What follows depends on the program; the boot
  set is defined in `kernel/src/programs.rs`.

## Capabilities

A capability names a kernel object and carries rights and a badge. Programs
refer to capabilities by handle, an integer resolved through the calling
process's own table on every use.

- Handle layout: bits 0..16 slot index, bits 16..48 slot generation, higher
  bits zero. Handle 0 is never valid. A slot's generation changes whenever its
  capability is deleted, moved away or revoked, so an old handle to a reused
  slot is reported as stale instead of naming the new capability.
- Tables have 64 slots; the system holds at most 512 capabilities in all.
- Kinds: `ENDPOINT` 1, `NOTIFICATION` 2, `DEVICE_MEMORY` 3, `IRQ` 4,
  `DEBUG_LOG` 5, `REPLY` 6.
- Rights: `READ` 1, `WRITE` 2, `SEND` 4, `RECV` 8, `GRANT` 16.
- A handle argument is checked in this order: malformed (`EBADH`), stale
  (`ESTALE`), wrong kind (`EKIND`), missing right (`EPERM`).

Derivation creates a child capability with a subset of the parent's rights.
It requires `GRANT` on the parent, so a capability without `GRANT` can be
moved but never copied, and the set of capabilities descending from it cannot
grow. A badge can be set when deriving from an unbadged capability; once set
it cannot be changed. Revoking a capability deletes all of its descendants in
every process, but not the capability itself. Deleting a capability makes its
children children of its own parent. When the last capability to an endpoint,
notification, device memory region or reply object is deleted, the object is
destroyed. Processes blocked on a destroyed endpoint or notification are
woken with `ESTALE`; a caller waiting on a destroyed reply object gets
`EPIPE`.

## System calls

`ecall` with the number in `a7` and arguments in `a0`..`a5`. Results are
returned in `a0` (and `a1`..`a4` where listed); all other registers are
preserved. Negative `a0` values are errors. "Needs" lists the kind and rights
the handle argument must have.

| nr | name            | arguments                  | result                                   | needs |
| -- | --------------- | -------------------------- | ---------------------------------------- | ----- |
| 0  | `exit`          | code (i32)                 | does not return                          | |
| 1  | `console_write` | log, ptr, len              | `len`                                    | `DEBUG_LOG`, `WRITE` |
| 2  | `yield`         |                            | 0                                        | |
| 3  | `getpid`        |                            | process id (≥ 1)                         | |
| 4  | `clock_us`      |                            | microseconds since machine reset         | |
| 10 | `cap_info`      | h                          | kind; `a1` rights, `a2` badge, `a3` size (device memory, else 0) | any capability |
| 11 | `cap_derive`    | h, rights, badge           | new handle in the caller's table          | `GRANT` |
| 12 | `cap_delete`    | h                          | 0                                        | any capability |
| 13 | `cap_revoke`    | h                          | number of capabilities deleted           | any capability |
| 20 | `send`          | ep, ptr, len, cap, flags   | 0                                        | `ENDPOINT` or `REPLY`, `SEND` |
| 21 | `recv`          | ep, ptr, max               | length; `a1` badge or bits, `a2` handle, `a3` kind, `a4` reply capability or 0 | `ENDPOINT`, `RECV` |
| 22 | `notify_signal` | n, bits                    | 0                                        | `NOTIFICATION`, `SEND` |
| 23 | `notify_wait`   | n                          | bits (non-zero)                          | `NOTIFICATION`, `RECV` |
| 24 | `notify_bind`   | n                          | 0                                        | `NOTIFICATION`, `RECV` |
| 25 | `call`          | ep, ptr, len, cap, flags, max | reply length; `a2` handle, `a3` kind | `ENDPOINT`, `SEND` |
| 30 | `irq_ack`       | irq                        | 0                                        | `IRQ`, `WRITE` |
| 31 | `map_device`    | dev, va                    | physical address of the region           | `DEVICE_MEMORY`, `READ`+`WRITE` |

Unknown numbers return `ENOSYS`.

| error    | value | meaning |
| -------- | ----- | ------- |
| `ENOSYS` | -1    | unknown system call |
| `EFAULT` | -2    | buffer not mapped with the needed permissions |
| `EINVAL` | -3    | bad argument (length, flags, address, reserved bit) |
| `EBADH`  | -4    | handle 0, slot out of range, or bits above 48 set |
| `ESTALE` | -5    | capability deleted, moved or revoked |
| `EKIND`  | -6    | capability is for another kind of object |
| `EPERM`  | -7    | missing right, amplification, copy without `GRANT`, re-badging |
| `ENOSPC` | -8    | capability table or page-table memory full |
| `EBUSY`  | -9    | already bound, already waited on, or address in use |
| `EPIPE`  | -10   | nobody can receive any more, or a call was not answered |

Codes -11 to -20 (`ENOENT`, `EEXIST`, `ENOTDIR`, `EISDIR`, `ENOTEMPTY`,
`ENAMETOOLONG`, `EIO`, `EROFS`, `EFBIG`, `EBADMSG`) are reserved for services,
so that a code means the same thing whichever side reports it.

### Buffers

User buffers must lie inside the user range, with every page mapped readable
(for data the kernel reads) or writable (for data it writes). Otherwise the
call returns `EFAULT` and has no effect. A zero length is never checked.

### `console_write`

Writes to the kernel's debug console. Up to 64 KiB (`EINVAL` beyond). Meant for
the console service's own diagnostics and for tests; programs normally print
through the console service. While the console service owns the UART, kernel
output is held back and written when the service is idle (see
`docs/architecture.md`).

### `cap_derive`

`rights` must be a subset of the source's rights (`EPERM` otherwise, also for
unknown bits). `badge` 0 keeps the source's badge; a non-zero badge is only
accepted if the source is unbadged or has the same badge.

### `send`, `recv`

- A message is up to 256 bytes (`IPC_MAX`; longer is `EINVAL`) plus at most
  one capability (`cap`, or 0 for none).
- `flags`: 0 copies the capability, which needs `GRANT` on it, and the
  receiver gets a child with the same rights and badge. `SEND_MOVE` (1) moves
  it: the sender's handle becomes stale, and the capability keeps its place in
  the derivation tree, so whoever could revoke it before still can. Other flag
  bits are `EINVAL`.
- `send` blocks until a receiver takes the message. If the transfer fails at
  that point (the receiver's table is full, or the sender's capability was
  deleted or revoked while it waited), `send` returns the error and nothing is
  delivered.
- `recv` blocks until a message arrives. The buffer must be writable for
  `min(max, 256)` bytes. A longer message is cut to the buffer and the rest is
  dropped; `a0` is the number of bytes delivered. `a1` is the badge of the
  sender's capability, `a2` the received capability's handle (or 0), `a3`
  `RECV_MESSAGE` (0).
- Senders and receivers are served in arrival order.
- Authority is checked when a call is made: a blocked sender whose endpoint
  capability is revoked while it waits still delivers its message.
- `send` returns `EPIPE` if no capability with `RECV` to the endpoint is
  left. Senders already queued when the last one goes away are woken with
  `EPIPE` (this path has no deterministic test yet).
- There is no timeout or non-blocking variant.

### `call` and reply capabilities

`call` sends a message like `send` (same checks, same capability transfer)
and then waits for the answer, which is written over the caller's buffer: up
to `max` bytes, at most 256, cut like a `recv`. `a0` is the length, `a2` the
handle of a capability sent with the answer (or 0), `a3` `RECV_MESSAGE`.

The receiver of a call gets, in `a4` of its `recv`, a reply capability:
kind `REPLY`, rights `SEND` only, so it cannot be copied (`EPERM`). It
answers the call once: `send` on it never blocks, and on success the reply
capability is deleted. Sending a reply capability with itself is `EINVAL`,
and `call` on one is `EKIND`. The call fails with `EPIPE` if the reply
capability is deleted unanswered or its holder exits; answering a caller
that has gone away returns `EPIPE`. A plain `send` gives the receiver no
reply capability (`a4` = 0).

### Notifications

A notification holds pending bits. Bit 63 is reserved: `notify_signal` with it
set is `EINVAL`, so `notify_wait` results are never negative.

- `notify_signal` ORs bits in. If a process is waiting in `notify_wait`, it is
  woken with all pending bits, which are cleared. Otherwise, if a process has
  bound the notification and is blocked in `recv`, its `recv` returns with
  `a0` = 0, `a1` = the bits (cleared), `a2` = 0, `a3` = `RECV_NOTIFICATION`
  (1).
- `notify_wait` returns pending bits at once (and clears them) or blocks. One
  waiter at a time (`EBUSY`).
- `notify_bind` makes the caller's `recv` calls also return for the
  notification, before any queued message. A process can bind one
  notification and a notification can be bound by one process (`EBUSY`).

### Interrupts and devices

The kernel attaches each interrupt line it hands out to a notification bit.
When the line fires, the kernel signals that bit and keeps the line masked
until the holder of the `IRQ` capability calls `irq_ack`, which is `EINVAL` if
the line has not fired.

`map_device` maps a device's register pages read/write at `va` (page-aligned,
inside the user range; otherwise `EINVAL`) and returns the region's physical
address. If any target page is already mapped it returns `EBUSY`; if
page-table memory runs out it returns `ENOSPC` and leaves nothing mapped.
Device pages belong to the device memory object: they are unmapped, never
freed, when the process ends. `cap_info` reports the region's size in `a3`.

## Console service protocol

Not part of the kernel ABI; implemented by `user/src/bin/console.rs` and
`ulib::console`. The first byte of a message on the console endpoint selects
the operation:

- `'W'` followed by bytes: print them (`\n` becomes `\r\n`).
- `'R'` with a capability attached: the next line typed on the console (without
  its line ending) is sent back on that capability, which the service then
  deletes. One reader at a time; further requests have their capability
  deleted.

## Faults

Any exception in user mode other than `ecall` (page faults, illegal
instructions, misaligned accesses, `ebreak`) terminates the process. The
kernel reports the cause on the console and continues with other processes.
A terminated process's capabilities are deleted.

## Not yet provided

Process creation from userspace, memory allocation, threads, timeouts and
non-blocking IPC, waiting for another process to exit (only callers and
senders are told, with `EPIPE`), files.
