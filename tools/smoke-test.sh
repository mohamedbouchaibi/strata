#!/usr/bin/env bash
# QEMU integration test.
#
#   positive: the default build discovers the platform from the device tree,
#             enables Sv39, passes the boot self-tests, prints STRATA BOOT OK
#             and powers off with status 0.
#   negative: each selftest-* feature build must print a KERNEL PANIC with the
#             expected cause, must not reach STRATA BOOT OK, and must exit with
#             nonzero status.
#
# Every QEMU run has a wall-clock timeout so a hung kernel fails the test.
set -uo pipefail

cd "$(dirname "$0")/.."
TIMEOUT="${SMOKE_TIMEOUT:-20}"
ELF=target/riscv64imac-unknown-none-elf/debug/strata-kernel
LOGDIR="${SMOKE_LOGDIR:-target/smoke}"
mkdir -p "$LOGDIR"
failures=0

# run_case <name> <expect-exit: zero|nonzero> <cargo features or ""> <pattern>...
# A pattern prefixed with '!' must NOT appear in the output.
# A pattern of the form 'A >> B' requires a line matching A before a line
# matching B.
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
        if [[ $pat == *" >> "* ]]; then
            local a=${pat%% >> *} b=${pat#* >> } la lb
            la=$(grep -n -m1 -- "$a" "$log" | cut -d: -f1)
            lb=$(grep -n -m1 -- "$b" "$log" | cut -d: -f1)
            if [[ -z $la || -z $lb || $la -ge $lb ]]; then
                ok=0; reason="${reason:+$reason; }order '$a' before '$b' not seen"
            fi
        elif [[ $pat == !* ]]; then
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
    "dtb: memory 0x80000000..0x88000000" \
    "dtb: uart ns16550a at 0x10000000" \
    "dtb: timebase 10000000 Hz" \
    "paging: sv39 enabled" \
    "selftest: breakpoint trap round-trip ok" \
    "selftest: 3 timer interrupts" \
    "selftest: frame allocator ok" \
    "selftest: page permissions ok" \
    "selftest: heap ok" \
    "hello from pid 2" \
    "proc: pid 2 (hello) exited with code 0" \
    "proc: pid 3 (fault-kernel-read) killed: load page fault" \
    "proc: pid 4 (fault-null-write) killed: store/AMO page fault" \
    "proc: pid 5 (fault-illegal) killed: illegal instruction" \
    "syscall-check: ok" \
    "proc: pid 6 (syscall-check) exited with code 0" \
    "proc: pid 1 (hog) exited with code 0" \
    "hello from pid 2 >> hog: done" \
    "syscall-check: ok >> hog: done" \
    "proc: all processes finished: 3 exited, 3 killed" \
    "proc: no frames leaked" \
    "STRATA BOOT OK" \
    "!isolation broken" \
    "!FAIL" \
    "!KERNEL PANIC"

run_case panic nonzero selftest-panic \
    "selftest: breakpoint trap round-trip ok" \
    "KERNEL PANIC" \
    "deliberate panic (selftest-panic)" \
    "!STRATA BOOT OK"

run_case illegal-insn nonzero selftest-illegal-insn \
    "KERNEL PANIC" \
    "kernel fault: illegal instruction (scause=0x2)" \
    "!STRATA BOOT OK"

run_case write-text nonzero selftest-write-text \
    "kernel fault: store/AMO page fault (scause=0xf)" \
    "!STRATA BOOT OK"

run_case exec-data nonzero selftest-exec-data \
    "kernel fault: instruction page fault (scause=0xc)" \
    "!STRATA BOOT OK"

run_case unmapped-access nonzero selftest-unmapped-access \
    "kernel fault: load page fault (scause=0xd)" \
    "stval=0x1000" \
    "!STRATA BOOT OK"

run_case stack-overflow nonzero selftest-stack-overflow \
    "KERNEL PANIC" \
    "kernel stack overflow" \
    "!STRATA BOOT OK"

# Leave the default build in place for `cargo run`.
cargo build -q

if (( failures )); then
    echo "$failures smoke case(s) failed"
    exit 1
fi
echo "all smoke cases passed"
