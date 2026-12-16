//! The console service: a user-space driver for the NS16550A UART.
//!
//! Initial capabilities (from the kernel): the console endpoint, the UART's
//! device memory, its interrupt line, a notification the interrupt signals,
//! and the kernel debug log for reporting setup failures.
//!
//! Serves `ulib::console` messages on the endpoint. Input arrives through the
//! bound notification: the driver drains the receive buffer, echoes, edits
//! the current line (backspace), and on Enter sends the line to the reader
//! that asked for it.
#![no_std]
#![no_main]

use core::ptr::{read_volatile, write_volatile};
use ulib::abi::{initial_handle, IPC_MAX, RECV_NOTIFICATION};
use ulib::{console, sys};

ulib::entry!(main);

const EP: usize = initial_handle(0);
const DEV: usize = initial_handle(1);
const IRQ: usize = initial_handle(2);
const NOTE: usize = initial_handle(3);
const LOG: usize = initial_handle(4);

/// Where the UART's registers are mapped in this process.
const UART: usize = 0x30_0000_0000;
const RBR: usize = 0;
const THR: usize = 0;
const IER: usize = 1;
const LSR: usize = 5;
const IER_RX_AVAILABLE: u8 = 1;
const LSR_DATA_READY: u8 = 1;
const LSR_THR_EMPTY: u8 = 1 << 5;

fn rd(off: usize) -> u8 {
    // SAFETY: UART registers mapped at UART by map_device; byte access.
    unsafe { read_volatile((UART + off) as *const u8) }
}

fn wr(off: usize, v: u8) {
    // SAFETY: as above.
    unsafe { write_volatile((UART + off) as *mut u8, v) }
}

fn put(b: u8) {
    while rd(LSR) & LSR_THR_EMPTY == 0 {}
    wr(THR, b);
}

fn put_bytes(s: &[u8]) {
    for &b in s {
        if b == b'\n' {
            put(b'\r');
        }
        put(b);
    }
}

fn main() -> i32 {
    if sys::map_device(DEV, UART).is_err() {
        sys::console_write(LOG, b"console: cannot map the uart\n");
        return 1;
    }
    if sys::notify_bind(NOTE) != 0 {
        sys::console_write(LOG, b"console: cannot bind the interrupt notification\n");
        return 1;
    }
    wr(IER, IER_RX_AVAILABLE);
    put_bytes(b"console: user-space uart driver ready\n");

    let mut msg = [0u8; IPC_MAX];
    let mut line = [0u8; 128];
    let mut len = 0;
    let mut line_done = false;
    let mut prev_cr = false;
    let mut reader = 0;
    loop {
        let m = match sys::recv(EP, &mut msg) {
            Ok(m) => m,
            Err(_) => return 1,
        };
        // The console answers no calls; refusing one tells the caller.
        if m.reply != 0 {
            sys::cap_delete(m.reply);
        }
        if m.kind == RECV_NOTIFICATION {
            while rd(LSR) & LSR_DATA_READY != 0 {
                let c = rd(RBR);
                let was_cr = core::mem::replace(&mut prev_cr, c == b'\r');
                if line_done || (c == b'\n' && was_cr) {
                    // A finished line waits for a reader; input until then
                    // is dropped. A \n right after \r is the same Enter.
                    continue;
                }
                match c {
                    b'\r' | b'\n' => {
                        put_bytes(b"\n");
                        line_done = true;
                    }
                    0x08 | 0x7f => {
                        if len > 0 {
                            len -= 1;
                            put_bytes(b"\x08 \x08");
                        }
                    }
                    c if len < line.len() => {
                        line[len] = c;
                        len += 1;
                        put(c);
                    }
                    _ => {}
                }
            }
            sys::irq_ack(IRQ);
        } else if m.len > 0 {
            match msg[0] {
                console::WRITE => put_bytes(&msg[1..m.len]),
                console::READ_LINE if m.cap != 0 && reader == 0 => reader = m.cap,
                _ => {
                    if m.cap != 0 {
                        sys::cap_delete(m.cap);
                    }
                }
            }
        }
        if line_done && reader != 0 {
            sys::send(reader, &line[..len], 0, 0);
            sys::cap_delete(reader);
            reader = 0;
            len = 0;
            line_done = false;
        }
    }
}
