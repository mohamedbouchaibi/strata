# User/kernel ABI (version 0, unstable)

Source of truth: `kcore/src/abi.rs`, shared by the kernel and `user/ulib`.
Until the first release this ABI may change without notice.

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
- 16 KiB of zeroed stack below `sp`; the page below the stack and the page
  above it are unmapped.
- All other registers are zero. There are no arguments or environment yet.

## System calls

`ecall` with the number in `a7` and arguments in `a0`..`a5`. The result is
returned in `a0`; all other registers are preserved. Negative results are
errors.

| nr | name            | arguments  | result                                   |
| -- | --------------- | ---------- | ---------------------------------------- |
| 0  | `exit`          | code (i32) | does not return                          |
| 1  | `console_write` | ptr, len   | `len`; `EFAULT`; `EINVAL` if len > 64 KiB |
| 2  | `yield`         |            | 0                                        |
| 3  | `getpid`        |            | process id (≥ 1)                         |
| 4  | `clock_us`      |            | microseconds since machine reset         |

Unknown numbers return `ENOSYS`.

| error    | value |
| -------- | ----- |
| `ENOSYS` | -1    |
| `EFAULT` | -2    |
| `EINVAL` | -3    |

`console_write` with `len == 0` returns 0 without inspecting `ptr`. Otherwise
the whole buffer must be inside the user range and every page mapped readable
for the process; if any byte is not, the call returns `EFAULT` and writes
nothing. One call's output is not interleaved with another's.

## Faults

Any exception in user mode other than `ecall` (page faults, illegal
instructions, misaligned accesses, `ebreak`) terminates the process. The
kernel reports the cause on the console and continues with other processes.

## Not yet provided

Capabilities and handles (Phase 4), IPC, process creation from userspace,
files, arguments, memory allocation syscalls, threads.
