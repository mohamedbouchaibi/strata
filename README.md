# Strata

Strata is an independent operating system for RISC-V 64, written from scratch
in Rust, currently targeting QEMU `virt`. The goal is a usable general-purpose
system (shell, persistent files, networking, multitasking, eventually a
desktop) built on a capability microkernel. Its distinguishing features
(transactional workspaces, per-application permissions, typed composition of
programs, resource inspection) rest on an explicit resource model, but nothing
in normal use requires knowing that model.

Current state: **Phase 4 of [ROADMAP.md](ROADMAP.md) complete**. The kernel
boots under OpenSBI, discovers the machine from the device tree, runs with
Sv39 paging, and runs isolated user processes loaded from ELF images with
preemptive scheduling. Processes hold capabilities, not ambient authority:
they talk through IPC endpoints, pass capabilities to each other, and can
revoke what they handed out ([docs/abi.md](docs/abi.md)). The UART driver is a
user process that gets keyboard interrupts through a notification. At boot
the kernel runs a fixed set of test programs, reports how each ended, checks
that nothing leaked, and powers off. There is no filesystem or shell yet. See
[docs/architecture.md](docs/architecture.md) for the structure and
[docs/spec/resource-model.md](docs/spec/resource-model.md) for the resource
model (specification only; implementation is Phase 8).

## Requirements (macOS, Apple Silicon)

```bash
brew install qemu rustup
```

Homebrew's `rustup` is keg-only. Put it on `PATH` (for example in `~/.zshrc`):

```bash
export PATH="/opt/homebrew/opt/rustup/bin:$HOME/.cargo/bin:$PATH"
```

The toolchain (Rust 1.100.1, `riscv64imac-unknown-none-elf`, rustfmt, clippy) is
pinned in `rust-toolchain.toml` and installed automatically on first `cargo`
invocation. Linux works the same way with `qemu-system-misc` and `opensbi`
from the distribution.

Tested with: QEMU 11.1.4 (bundled OpenSBI v1.8.1, SBI 3.0), macOS 26.2, arm64.

## Build, run, test

```bash
cargo build                 # kernel ELF in target/riscv64imac-unknown-none-elf/debug/
cargo run                   # boot in QEMU (type a line when asked; Ctrl-A then X quits)
tools/host-test.sh          # unit tests for kcore, on the host
tools/smoke-test.sh         # QEMU integration tests, see below
```

`cargo run` uses `tools/qemu-run.sh`, which runs:

```
qemu-system-riscv64 -machine virt -cpu rv64 -smp 1 -m 128M -nographic -bios default -kernel <elf>
```

The boot run waits for one line of keyboard input (`readline-check`), so
`cargo run` pauses at `readline: type a line and press enter`.

`tools/smoke-test.sh` boots several builds of the kernel, each under a
wall-clock timeout. The default build must pass every boot self-test and run
the user programs with the expected outcome for each: the faulting ones are
killed, `hello` finishes before the CPU-bound `hog`, the capability checks
pass, and a line typed into the serial port (sent once the prompt appears)
comes back through the console driver. Nothing may leak, and the run must
exit 0. Each `selftest-*` feature build injects one failure and must panic with the
expected cause and exit 1:

| case              | feature                    | expected panic cause                      |
| ----------------- | -------------------------- | ----------------------------------------- |
| `boot`            | none                       | none; `STRATA BOOT OK`, exit 0            |
| `panic`           | `selftest-panic`           | the panic message                         |
| `illegal-insn`    | `selftest-illegal-insn`    | illegal instruction                       |
| `write-text`      | `selftest-write-text`      | store page fault (text is R+X)            |
| `exec-data`       | `selftest-exec-data`       | instruction page fault (data is R+W)      |
| `unmapped-access` | `selftest-unmapped-access` | load page fault at 0x1000                 |
| `stack-overflow`  | `selftest-stack-overflow`  | kernel stack overflow (guard page)        |

Logs go to `target/smoke/`.

## Layout

```
kernel/
  linker.ld                 load address, section alignment, stack slot + guard
  src/arch/riscv64/entry.s  _start: gp, sp, zero .bss, call kmain
  src/arch/riscv64/trap.s   trap entry/exit, stack overflow check
  src/main.rs               kmain, panic handler
  src/platform.rs           device tree discovery
  src/memory.rs             frame allocator setup, kernel page table, heap
  src/console.rs            kernel console: UART, then SBI once the driver owns it
  src/sbi.rs                SBI calls, shutdown
  src/trap.rs               trap dispatch
  src/timer.rs              periodic supervisor timer
  src/sync.rs               interrupt-masking spinlock
  src/selftest.rs           boot self-tests and injected failures
  src/process.rs            processes, scheduler, blocking, ELF loading, user traps
  src/syscall.rs            syscalls: capabilities, IPC, notifications, devices
  src/object.rs             endpoints, notifications, device regions, irq lines
  src/plic.rs               interrupt controller
  src/programs.rs           embedded user programs, initial capabilities, boot run
  build.rs                  links the kernel; builds user/ and embeds it
kcore/                      hardware-independent logic, unit-tested on the host
  src/fdt.rs                device tree parser
  src/frame.rs              physical frame allocator
  src/heap.rs               size-class heap
  src/sv39.rs               Sv39 page tables
  src/elf.rs                ELF64 executable validation
  src/cap.rs                capability tables, derivation tree, revocation
  src/abi.rs                syscall numbers, errors, rights, user address range
user/                       user programs (separate workspace, riscv64imac)
  src/lib.rs                ulib: syscalls, println via the console, entry, panic
  src/bin/console.rs        user-space UART driver and console service
  src/bin/                  hello, hog, fault-*, syscall-check, cap-check,
                            cap-peer, readline-check
  tests/fixtures/           DTB dumped from QEMU virt
tools/                      QEMU runner, smoke test, host test
docs/                       architecture, ABI, resource model specification
```

## Dependencies

The kernel has no third-party crate dependencies. External components: QEMU and its bundled
OpenSBI firmware (`-bios default`). The firmware version is therefore determined
by the QEMU installation; pinning it is an open item in the roadmap.

## License

MIT, see [LICENSE](LICENSE).
