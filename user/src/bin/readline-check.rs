//! Asks the console for one line of input and prints it. The reply
//! capability is a send-only child of this program's own endpoint, moved to
//! the console, so this program's handle to it must go stale.
#![no_std]
#![no_main]

use ulib::abi::{err, initial_handle, rights, RECV_MESSAGE, SEND_MOVE, STDOUT};
use ulib::{console, println, sys};

ulib::entry!(main);

const REPLY: usize = initial_handle(1);

fn main() -> i32 {
    println!("readline: type a line and press enter");
    let child = match sys::cap_derive(REPLY, rights::SEND, 0) {
        Ok(h) => h,
        Err(e) => {
            println!("readline: FAIL derive: {}", e);
            return 1;
        }
    };
    let r = sys::send(STDOUT, &[console::READ_LINE], child, SEND_MOVE);
    if r != 0 {
        println!("readline: FAIL send: {}", r);
        return 1;
    }
    if sys::cap_info(child) != Err(err::ESTALE) {
        println!("readline: FAIL moved capability still usable");
        return 1;
    }
    let mut buf = [0u8; 128];
    match sys::recv(REPLY, &mut buf) {
        Ok(m) if m.kind == RECV_MESSAGE && m.cap == 0 => {
            let text = core::str::from_utf8(&buf[..m.len]).unwrap_or("<not utf-8>");
            println!("readline: got \"{}\" ({} bytes)", text, m.len);
            0
        }
        other => {
            println!("readline: FAIL recv: {:?}", other);
            1
        }
    }
}
