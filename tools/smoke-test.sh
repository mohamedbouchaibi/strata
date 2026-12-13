#!/usr/bin/env bash
# QEMU integration test.
#
#   positive: the default build discovers the platform from the device tree,
#             enables Sv39, passes the boot self-tests, runs the user
#             programs (console driver, capability and IPC checks, a line of
#             serial input), prints STRATA BOOT OK and powers off with
#             status 0.
#   negative: each selftest-* feature build must print a KERNEL PANIC with the
#             expected cause, must not reach STRATA BOOT OK, and must exit with
#             nonzero status.
#
# Every QEMU run has a wall-clock timeout so a hung kernel fails the test.
# Logs are searched with grep -a: firmware banners can contain stray NUL
# bytes, which would otherwise make grep treat a log as binary.
#
# Serial input: a case can set CASE_PROMPT and CASE_INPUT. The input is
# typed into QEMU's serial port only once the prompt appears in the output,
# like a person at the keyboard. (Input that is already waiting when the
# firmware starts is partly discarded: OpenSBI reads the UART's receive
# register while setting the UART up.)
set -uo pipefail

cd "$(dirname "$0")/.."
TIMEOUT="${SMOKE_TIMEOUT:-20}"
ELF=target/riscv64imac-unknown-none-elf/debug/strata-kernel
LOGDIR="${SMOKE_LOGDIR:-target/smoke}"
mkdir -p "$LOGDIR"
failures=0
CASE_PROMPT=""
CASE_INPUT=""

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

    local fifo="$LOGDIR/$name.stdin"
    rm -f "$fifo"
    mkfifo "$fifo"
    qemu-system-riscv64 -machine virt -cpu rv64 -smp 1 -m 128M \
        -display none -serial stdio -monitor none -bios default \
        -kernel "$ELF" <"$fifo" >"$log" 2>&1 &
    local pid=$!
    # Opening the write end lets QEMU's open of the read end complete. It
    # stays open, so QEMU never sees end of input.
    exec 3>"$fifo"
    ( sleep "$TIMEOUT"; kill -9 "$pid" 2>/dev/null ) &
    local watchdog=$!
    if [[ -n $CASE_INPUT ]]; then
        while kill -0 "$pid" 2>/dev/null && ! grep -a -q -- "$CASE_PROMPT" "$log"; do
            sleep 0.1
        done
        printf '%s' "$CASE_INPUT" >&3
    fi
    wait "$pid"
    local status=$?
    exec 3>&-
    rm -f "$fifo"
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
            la=$(grep -a -n -m1 -- "$a" "$log" | cut -d: -f1)
            lb=$(grep -a -n -m1 -- "$b" "$log" | cut -d: -f1)
            if [[ -z $la || -z $lb || $la -ge $lb ]]; then
                ok=0; reason="${reason:+$reason; }order '$a' before '$b' not seen"
            fi
        elif [[ $pat == !* ]]; then
            if grep -a -q -- "${pat:1}" "$log"; then
                ok=0; reason="${reason:+$reason; }unexpected '${pat:1}'"
            fi
        elif ! grep -a -q -- "$pat" "$log"; then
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

CASE_PROMPT="readline: type a line"
CASE_INPUT=$'hello strata\r'
run_case boot zero "" \
    "Strata 0.1.0" \
    "dtb: memory 0x80000000..0x88000000" \
    "dtb: uart ns16550a at 0x10000000" \
    "dtb: timebase 10000000 Hz" \
    "paging: sv39 enabled" \
    "plic: 0xc000000" \
    "selftest: breakpoint trap round-trip ok" \
    "selftest: 3 timer interrupts" \
    "selftest: frame allocator ok" \
    "selftest: page permissions ok" \
    "selftest: heap ok" \
    "proc: spawned pid 1 (console, .*uart 0x10000000 irq 10 handed over" \
    "console: user-space uart driver ready" \
    "hello from pid 3" \
    "proc: pid 3 (hello) exited with code 0" \
    "proc: pid 4 (fault-kernel-read) killed: load page fault" \
    "proc: pid 5 (fault-null-write) killed: store/AMO page fault" \
    "proc: pid 6 (fault-illegal) killed: illegal instruction" \
    "syscall-check: ok" \
    "proc: pid 7 (syscall-check) exited with code 0" \
    "cap-check: ok (" \
    "proc: pid 8 (cap-check) exited with code 0" \
    "cap-peer: ok" \
    "proc: pid 9 (cap-peer) exited with code 0" \
    "readline: type a line >> readline: got \"hello strata\" (12 bytes)" \
    "proc: pid 10 (readline-check) exited with code 0" \
    "proc: pid 2 (hog) exited with code 0" \
    "hello from pid 3 >> hog: done" \
    "syscall-check: ok >> hog: done" \
    "proc: stopping daemon pid 1 (console)" \
    "proc: all processes finished: 6 exited, 3 killed, 1 daemon stopped" \
    "cap: no capabilities or objects outlived their processes" \
    "proc: no frames leaked" \
    "STRATA BOOT OK" \
    "!isolation broken" \
    "!FAIL" \
    "!kernel output lost" \
    "!spurious interrupt" \
    "!KERNEL PANIC"
CASE_PROMPT=""
CASE_INPUT=""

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
