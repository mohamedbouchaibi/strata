#!/usr/bin/env bash
# QEMU integration test for Phase 1.
#
#   positive: default build prints the boot banner, passes the trap and timer
#             self-tests, prints STRATA BOOT OK and powers off with status 0.
#   negative: selftest-panic and selftest-illegal-insn builds must print a
#             KERNEL PANIC with the expected cause and exit with nonzero status.
#
# Every QEMU run has a wall-clock timeout so a hung kernel fails the test.
set -uo pipefail

cd "$(dirname "$0")/.."
TIMEOUT="${SMOKE_TIMEOUT:-20}"
ELF=target/riscv64gc-unknown-none-elf/debug/strata-kernel
LOGDIR="${SMOKE_LOGDIR:-target/smoke}"
mkdir -p "$LOGDIR"
failures=0

# run_case <name> <expect-exit: zero|nonzero> <cargo features or ""> <pattern>...
# A pattern prefixed with '!' must NOT appear in the output.
run_case() {
    local name=$1 expect=$2 features=$3
    shift 3
    local log="$LOGDIR/$name.log"

    if [[ -n $features ]]; then
        cargo build -q --features "$features" || { echo "FAIL $name: build"; failures=$((failures+1)); return; }
    else
        cargo build -q || { echo "FAIL $name: build"; failures=$((failures+1)); return; }
    fi

    qemu-system-riscv64 -machine virt -cpu rv64 -smp 1 -m 128M \
        -display none -serial stdio -monitor none -bios default \
        -kernel "$ELF" </dev/null >"$log" 2>&1 &
    local pid=$!
    ( sleep "$TIMEOUT"; kill -9 "$pid" 2>/dev/null ) &
    local watchdog=$!
    wait "$pid"
    local status=$?
    kill "$watchdog" 2>/dev/null
    wait "$watchdog" 2>/dev/null

    local ok=1 reason=""
    if (( status == 137 )); then
        ok=0; reason="timed out after ${TIMEOUT}s"
    elif [[ $expect == zero && $status -ne 0 ]]; then
        ok=0; reason="exit status $status, expected 0"
    elif [[ $expect == nonzero && $status -eq 0 ]]; then
        ok=0; reason="exit status 0, expected nonzero"
    fi
    for pat in "$@"; do
        if [[ $pat == !* ]]; then
            if grep -q -- "${pat:1}" "$log"; then
                ok=0; reason="${reason:+$reason; }unexpected '${pat:1}'"
            fi
        elif ! grep -q -- "$pat" "$log"; then
            ok=0; reason="${reason:+$reason; }missing '$pat'"
        fi
    done

    if (( ok )); then
        echo "ok   $name (exit $status)"
    else
        echo "FAIL $name: $reason (log: $log)"
        sed 's/^/     | /' "$log"
        failures=$((failures+1))
    fi
}

run_case boot zero "" \
    "Strata 0.1.0" \
    "sbi: spec v" \
    "selftest: breakpoint trap round-trip ok" \
    "selftest: 3 timer interrupts" \
    "STRATA BOOT OK"

run_case panic nonzero selftest-panic \
    "selftest: breakpoint trap round-trip ok" \
    "KERNEL PANIC" \
    "deliberate panic (selftest-panic)" \
    "!STRATA BOOT OK"

run_case illegal-insn nonzero selftest-illegal-insn \
    "KERNEL PANIC" \
    "kernel fault: illegal instruction (scause=0x2)" \
    "!STRATA BOOT OK"

# Leave the default build in place for `cargo run`.
cargo build -q

if (( failures )); then
    echo "$failures smoke case(s) failed"
    exit 1
fi
echo "all smoke cases passed"
