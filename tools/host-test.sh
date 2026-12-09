#!/usr/bin/env bash
# Runs the host-side unit tests (crates that do not need the RISC-V target).
set -euo pipefail
cd "$(dirname "$0")/.."
host=$(rustc -vV | sed -n 's/^host: //p')
cargo test -p strata-kcore --target "$host" "$@"
