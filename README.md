# Strata

Strata is an independent operating system for RISC-V 64, written from scratch
in Rust, currently targeting QEMU `virt`. The goal is a usable general-purpose
system (shell, persistent files, networking, multitasking, eventually a
desktop) built on a capability microkernel. Its distinguishing features
(transactional workspaces, per-application permissions, typed composition of
programs, resource inspection) rest on an explicit resource model, but nothing
in normal use requires knowing that model.

Current state: **Phase 1 of [ROADMAP.md](ROADMAP.md)**. The kernel boots under
OpenSBI in S-mode, writes to the UART, handles traps and timer interrupts, and
powers off. There is no memory management, no processes, no filesystem and no
shell yet. See [docs/architecture.md](docs/architecture.md) for the intended
structure and [docs/spec/resource-model.md](docs/spec/resource-model.md) for the
resource model (specification only; implementation is Phase 8).

## Requirements (macOS, Apple Silicon)

```bash
brew install qemu rustup
```

Homebrew's `rustup` is keg-only. Put it on `PATH` (for example in `~/.zshrc`):

```bash
export PATH="/opt/homebrew/opt/rustup/bin:$HOME/.cargo/bin:$PATH"
```

The toolchain (Rust 1.100.1, `riscv64gc-unknown-none-elf`, rustfmt, clippy) is
pinned in `rust-toolchain.toml` and installed automatically on first `cargo`
invocation. Linux works the same way with `qemu-system-misc` and `opensbi`
from the distribution.

Tested with: QEMU 11.1.4 (bundled OpenSBI v1.8.1, SBI 3.0), macOS 26.2, arm64.

## Build, run, test

```bash
cargo build                 # kernel ELF in target/riscv64gc-unknown-none-elf/debug/
cargo run                   # boot in QEMU (exit with Ctrl-A then X)
tools/smoke-test.sh         # QEMU integration test, see below
```

`cargo run` uses `tools/qemu-run.sh`, which runs:

```
qemu-system-riscv64 -machine virt -cpu rv64 -smp 1 -m 128M -nographic -bios default -kernel <elf>
```

`tools/smoke-test.sh` boots three builds of the kernel, each under a wall-clock
timeout:

| case           | build feature           | expected                                              |
| -------------- | ----------------------- | ----------------------------------------------------- |
| `boot`         | none                    | banner, trap and timer self-tests, `STRATA BOOT OK`, exit 0 |
| `panic`        | `selftest-panic`        | `KERNEL PANIC` with the panic message, exit 1         |
| `illegal-insn` | `selftest-illegal-insn` | `KERNEL PANIC: kernel fault: illegal instruction`, exit 1 |

Logs go to `target/smoke/`.

## Layout

```
kernel/
  linker.ld                 load address 0x80200000, 64 KiB boot stack
  src/arch/riscv64/entry.s  _start: gp, sp, zero .bss, call kmain
  src/arch/riscv64/trap.s   trap entry/exit, 272-byte frame
  src/main.rs               kmain, panic handler
  src/console.rs            polled NS16550A output
  src/sbi.rs                SBI base/TIME/SRST calls, shutdown
  src/trap.rs               trap dispatch
  src/timer.rs              periodic supervisor timer
  src/selftest.rs           boot-time trap and timer checks
tools/                      QEMU runner and smoke test
docs/spec/                  resource model and research hypotheses
```

## Dependencies

The kernel has no crate dependencies. External components: QEMU and its bundled
OpenSBI firmware (`-bios default`). The firmware version is therefore determined
by the QEMU installation; pinning it is an open item in the roadmap.

## License

MIT, see [LICENSE](LICENSE).
