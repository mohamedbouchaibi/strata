#!/usr/bin/env bash
# Boots a Strata kernel ELF on QEMU virt with QEMU's bundled OpenSBI.
# Used as the cargo runner, so `cargo run` boots the kernel.
# Exit QEMU manually with Ctrl-A then X.
set -euo pipefail
kernel="${1:?usage: qemu-run.sh <kernel-elf>}"
exec qemu-system-riscv64 \
    -machine virt -cpu rv64 -smp 1 -m 128M \
    -nographic -bios default \
    -kernel "$kernel"
