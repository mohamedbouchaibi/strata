//! The other end of cap-check's endpoint. For each command it checks what it
//! received and sends a verdict back on the endpoint: one byte, 1 if as
//! expected, 0 if not. Commands sent with `call` are also answered (or
//! refused) through their reply capability. On "exit" it exits holding an
//! unanswered reply capability.
#![no_std]
#![no_main]

use ulib::abi::{err, initial_handle, kind, rights, SEND_MOVE};
use ulib::println;
use ulib::sys::{self, CapInfo};

ulib::entry!(main);

const EP: usize = initial_handle(1);

fn main() -> i32 {
    let mut ok = true;
    // Derived for it by the kernel: badged, SEND|RECV, no GRANT.
    let own = sys::cap_info(EP);
    let want = CapInfo {
        kind: kind::ENDPOINT,
        rights: rights::SEND | rights::RECV,
        badge: 77,
    };
    if own != Ok(want) || sys::cap_derive(EP, rights::SEND, 0) != Err(err::EPERM) {
        println!("cap-peer: FAIL own capability: {:?}", own);
        ok = false;
    }
    let mut copy = 0;
    let mut buf = [0u8; 16];
    loop {
        let m = match sys::recv(EP, &mut buf) {
            Ok(m) => m,
            Err(e) => {
                println!("cap-peer: FAIL recv: {}", e);
                return 1;
            }
        };
        let cmd = &buf[..m.len];
        let good = match cmd {
            b"copy" => {
                copy = m.cap;
                let want = CapInfo {
                    kind: kind::ENDPOINT,
                    rights: rights::SEND | rights::GRANT,
                    badge: 5,
                };
                m.badge == 0 && sys::cap_info(m.cap) == Ok(want)
            }
            b"move" => {
                let want = CapInfo {
                    kind: kind::ENDPOINT,
                    rights: rights::SEND,
                    badge: 9,
                };
                sys::cap_info(m.cap) == Ok(want) && sys::cap_delete(m.cap) == 0
            }
            b"stale?" => sys::cap_info(copy) == Err(err::ESTALE),
            b"echo" => {
                m.reply != 0
                    && sys::send(m.reply, b"echo!", 0, 0) == 0
                    && sys::cap_info(m.reply) == Err(err::ESTALE)
            }
            b"c" => sys::send(m.reply, b"echo!", 0, 0) == 0,
            b"misuse" => {
                let r = m.reply;
                let want = CapInfo {
                    kind: kind::REPLY,
                    rights: rights::SEND,
                    badge: 0,
                };
                let mut b = [0u8; 4];
                sys::cap_info(r) == Ok(want)
                    && sys::cap_derive(r, rights::SEND, 0) == Err(err::EPERM)
                    && sys::call(r, &mut b, 1, 0, 0).map(|x| x.len) == Err(err::EKIND)
                    && sys::send(r, b"x", r, SEND_MOVE) == err::EINVAL
                    && sys::send(r, b"ok", 0, 0) == 0
            }
            b"drop" => m.reply != 0 && sys::cap_delete(m.reply) == 0,
            // Leave without answering; the kernel tells the caller.
            b"exit" => break,
            _ => false,
        };
        if !good {
            println!("cap-peer: FAIL on {:?}", core::str::from_utf8(cmd));
            ok = false;
        }
        if sys::send(EP, &[good as u8], 0, 0) != 0 {
            println!("cap-peer: FAIL reply");
            return 1;
        }
    }
    if ok {
        println!("cap-peer: ok");
        0
    } else {
        1
    }
}
